//! Secrets together with everything else.

mod common;
use common::Project;

/// Two hosts; `web1` renders its own and a shared secret into a config file.
fn fleet() -> Project {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("init.cvl", ""),
        (
            "templates/app.tmpl",
            "db=<%= data.db %>\nsmtp=<%= smtp.password %>\n",
        ),
    ]);
    p.secrets(&["web1", "db1"], r#""data/smtp.cvl" = ["web1", "db1"]"#);
    p.edit(
        "data/web1.cvl",
        r#"return { db = caravel.encrypt("db-s3cret-value") }"#,
    )
    .ok();
    p.edit(
        "data/smtp.cvl",
        r#"return { password = caravel.encrypt("smtp-s3cret-value") }"#,
    )
    .ok();
    p.write(
        "init.cvl",
        r#"
local data = require("data/web1")
local smtp = require("data/smtp")
caravel.core.File{ path = "OUT/app.conf", template = "templates/app.tmpl", vars = { data = data, smtp = smtp } }
"#,
    );
    p
}

const PLAIN: &str = "s3cret-value";

#[test]
fn secrets_flow_through_data_and_templates_without_leaking() {
    let p = fleet();
    let check = p.run_as("web1", &["apply", ".", "--check", "--diff"]);
    let apply = p.run_as("web1", &["apply", ".", "--diff"]);
    let again = p.run_as("web1", &["apply", ".", "--diff"]);
    assert_eq!(check.ok().counts(), (0, 0, 1, 0, 0));
    assert_eq!(apply.ok().counts(), (0, 1, 0, 0, 0));
    assert_eq!(again.ok().counts(), (1, 0, 0, 0, 0));
    assert_eq!(
        p.out("app.conf"),
        "db=db-s3cret-value\nsmtp=smtp-s3cret-value\n"
    );
    assert_eq!(p.out_mode("app.conf"), 0o600);
    for run in [&check, &apply, &again] {
        assert!(!run.output.contains(PLAIN), "{}", run.output);
        assert!(!run.report.to_string().contains(PLAIN));
    }
}

#[test]
fn a_host_without_the_key_changes_nothing() {
    let p = fleet();
    p.run_as("db1", &["apply", "."])
        .fails_with("your key cannot open data/web1.cvl");
    p.run_as("stranger", &["apply", "."])
        .fails_with("no private key");
    assert!(!p.out_exists("app.conf"));
}

#[test]
fn every_way_of_printing_a_secret_is_masked() {
    let p = fleet();
    p.write(
        "init.cvl",
        r#"
local db = require("data/web1").db
print(db, { db })
print("wrapped [" .. db .. "]")
caravel.core.Exec{ command = "echo $PASSWORD > OUT/env", environment = { PASSWORD = db } }
caravel.core.Exec{ name = "use " .. db, command = "true" }
caravel.core.File{ path = "OUT/direct", content = db }
error("could not connect with " .. db)
"#,
    );
    let run = p.run_as("web1", &["apply", ".", "--diff"]);
    run.fails_with("could not connect with (secret)");
    assert!(run.output.contains("wrapped [(secret)]"));
    assert!(!run.output.contains(PLAIN), "{}", run.output);
    assert!(!run.report.to_string().contains(PLAIN), "{}", run.report);
    assert_eq!(p.out("env"), "db-s3cret-value\n");
    assert_eq!(p.out("direct"), "db-s3cret-value");
}

#[test]
fn a_failing_command_given_a_secret_does_not_show_its_output() {
    let p = fleet();
    p.write(
        "init.cvl",
        r#"
local db = require("data/web1").db
caravel.core.Exec{ command = "echo " .. db .. " | rev >&2; exit 1" }
"#,
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.fails_with("failed: Exec ");
    // Reversed, so masking alone would not have caught it.
    assert!(!run.output.contains("eulav-terc3s-bd"), "{}", run.output);
    assert!(!run.report.to_string().contains("eulav-terc3s-bd"));
}

#[test]
fn awkward_values_survive_the_round_trip() {
    let p = fleet();
    p.edit(
        "data/web1.cvl",
        "return {\n  quote = caravel.encrypt(\"say \\\"hi\\\" \\\\ ok\"),\n  unicode = caravel.encrypt(\"pässwörd ⚓\"),\n  pem = caravel.encrypt([[\n-----BEGIN KEY-----\nabcdefgh\n-----END KEY-----\n]]),\n}",
    )
    .ok();
    p.write(
        "init.cvl",
        r#"
local d = require("data/web1")
caravel.core.File{ path = "OUT/quote", content = d.quote }
caravel.core.File{ path = "OUT/unicode", content = d.unicode }
caravel.core.File{ path = "OUT/pem", content = d.pem }
"#,
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.ok();
    assert_eq!(p.out("quote"), "say \"hi\" \\ ok");
    assert_eq!(p.out("unicode"), "pässwörd ⚓");
    assert_eq!(
        p.out("pem"),
        "-----BEGIN KEY-----\nabcdefgh\n-----END KEY-----\n"
    );

    // Decrypting and saving again must not alter or re-encrypt anything.
    let before = p.read("data/web1.cvl");
    let shown = p.run(&["secrets", "decrypt", "data/web1.cvl"]);
    let shown = shown.ok().output.clone();
    p.edit("data/web1.cvl", shown.trim_end()).ok();
    assert_eq!(p.read("data/web1.cvl"), before);
}

#[test]
fn the_whole_life_of_a_fleet() {
    let p = fleet();
    p.run(&["validate", "."]).ok();

    // A new host joins the shared file.
    let web2 = p.keygen("web2");
    let config = p
        .read("Caravel.toml")
        .replace(
            "[secrets.hosts]\n",
            &format!("[secrets.hosts]\nweb2 = \"{web2}\"\n"),
        )
        .replace(r#"["web1", "db1"]"#, r#"["web1", "db1", "web2"]"#);
    p.write("Caravel.toml", &config);
    p.run(&["validate", "."]).fails_with("out of date");
    p.run(&["secrets", "sync"]).fails_with("--yes");
    let own = p.read("data/web1.cvl");
    p.run(&["secrets", "sync", "--yes"]).ok();
    assert_eq!(p.read("data/web1.cvl"), own, "its readers are the same");
    p.run_as("web2", &["secrets", "decrypt", "data/smtp.cvl"])
        .ok();
    p.run_as("web2", &["secrets", "decrypt", "data/web1.cvl"])
        .fails_with("cannot open");

    // A second admin takes over, and the first is removed.
    let second = p.keygen("second");
    let config = p.read("Caravel.toml").replace(
        "[secrets.admins]\n",
        &format!("[secrets.admins]\nsecond = \"{second}\"\n"),
    );
    p.write("Caravel.toml", &config);
    p.run(&["secrets", "sync", "--yes"]).ok();
    let without_first: String = p
        .read("Caravel.toml")
        .lines()
        .filter(|l| !l.starts_with("admin ="))
        .map(|l| format!("{l}\n"))
        .collect();
    p.write("Caravel.toml", &without_first);
    p.run_as("second", &["secrets", "sync", "--yes"]).ok();
    p.run(&["secrets", "decrypt", "data/web1.cvl"])
        .fails_with("cannot open");
    p.run_as("second", &["secrets", "decrypt", "data/web1.cvl"])
        .ok();
    // The hosts carry on working.
    p.run_as("web1", &["apply", "."]).ok();
    assert!(p.out("app.conf").contains("smtp-s3cret-value"));
}

#[test]
fn encrypted_files_are_rekeyed_with_their_folder() {
    let p = fleet();
    std::fs::write(p.root("tls.key"), "PRIVATE KEY MATERIAL\n").unwrap();
    let source = p.root("tls.key").display().to_string();
    let file = "data/web1/tls.key.age";
    p.run(&[
        "secrets", "encrypt", "--for", file, "--file", &source, "--yes",
    ])
    .ok();
    let before = std::fs::read(p.root("repo").join(file)).unwrap();

    // Every change of admins encrypts the file again.
    let second = p.keygen("second");
    let with = p.read("Caravel.toml").replace(
        "[secrets.admins]\n",
        &format!("[secrets.admins]\nsecond = \"{second}\"\n"),
    );
    p.write("Caravel.toml", &with);
    p.run(&["secrets", "sync", "--yes"]).ok();
    assert_ne!(std::fs::read(p.root("repo").join(file)).unwrap(), before);
    p.run_as("second", &["secrets", "decrypt", file]).ok();
    p.write(
        "Caravel.toml",
        &with.replace(&format!("second = \"{second}\"\n"), ""),
    );
    p.run(&["secrets", "sync"]).ok();

    p.write(
        "init.cvl",
        &format!(r#"caravel.core.File{{ path = "OUT/tls", source = "{file}" }}"#),
    );
    p.run_as("web1", &["apply", "."]).ok();
    assert_eq!(p.out("tls"), "PRIVATE KEY MATERIAL\n");
    p.run_as("second", &["apply", ".", "--check"])
        .fails_with("cannot open");
}

#[test]
fn the_settings_of_the_machine_and_a_damaged_lock() {
    let p = fleet();
    let config = p.root("config.toml");
    let with = |settings: &str, args: &[&str]| {
        std::fs::write(&config, settings).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
            .args(args)
            .arg("--config")
            .arg(&config)
            .current_dir(p.root("repo"))
            .env("HOME", p.root("nowhere"))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };
    let key = format!("key_file = {:?}\n", p.key("web1"));
    let text = with(&key, &["apply", "."]);
    assert!(
        !text.contains("failed") && !text.contains("error"),
        "{text}"
    );
    p.fact("role.yaml", "role: web\n");
    let facts = format!("facts_dir = {:?}\n", p.root("facts.d"));
    assert_eq!(with(&facts, &["facts", "role"]), "web\n");
    // Without its key there is nothing to decrypt with.
    let missing = format!("key_file = {:?}\n", p.root("none"));
    let text = with(&missing, &["apply", "."]);
    assert!(
        text.contains("no private key") && text.contains("none"),
        "{text}"
    );
    for (settings, wanted) in [
        (
            "key_file = \"key.txt\"\n",
            "key_file must be an absolute path",
        ),
        ("key_fil = \"/key.txt\"\n", "unknown field `key_fil`"),
    ] {
        let text = with(settings, &["apply", "."]);
        assert!(
            text.contains(wanted) && text.contains("config.toml"),
            "{text}"
        );
    }

    let lock = p.read("secrets.lock");
    p.write(
        "secrets.lock",
        &format!("<<<<<<< HEAD\n{lock}>>>>>>> other\n"),
    );
    p.run(&["validate", "."])
        .fails_with("after a merge conflict");
    // Hosts do not need it.
    p.run_as("web1", &["apply", "."]).ok();
}
