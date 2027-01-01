//! Secrets together with everything else.

mod common;
use std::fs;
use std::os::unix::fs::PermissionsExt;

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
local data = require("data/web1").unseal()
local smtp = require("data/smtp").unseal()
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
    // Like any other new file, but with a warning, also before it is there.
    assert_eq!(p.out_mode("app.conf"), 0o644);
    for run in [&check, &apply, &again] {
        run.says("(mode 0644); recommend setting `mode` to \"0600\"");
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
local db = require("data/web1").unseal().db
print(db, { db })
print("wrapped [" .. db .. "]")
caravel.core.Exec{ command = "echo $PASSWORD > OUT/env", environment = { PASSWORD = db } }
caravel.core.Exec{ name = "use " .. db, command = "true" }
caravel.core.File{ path = "OUT/direct", content = db }
caravel.core.Exec{ name = "connect", command = "echo could not connect with $P; false", environment = { P = db } }
"#,
    );
    let run = p.run_as("web1", &["apply", ".", "--diff"]);
    run.fails_with("Exec connect");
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
local db = require("data/web1").unseal().db
caravel.core.Exec{ command = "echo " .. db .. " | tr a-z- n-za-m_ >&2; exit 1" }
"#,
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.fails_with("failed: Exec ");
    // Changed, so masking alone would not have caught it.
    assert!(!run.output.contains("qo_f3peg_inyhr"), "{}", run.output);
    assert!(!run.report.to_string().contains("qo_f3peg_inyhr"));
}

#[test]
fn a_secret_in_an_error_of_the_manifest_is_masked() {
    let p = fleet();
    // Only the real run gets there, as what was just made is `changed`.
    p.write(
        "init.cvl",
        r#"
local db = require("data/web1").unseal().db
local f = caravel.core.File{ path = "OUT/x", content = "x" }
if f.changed then error("could not connect with " .. db) end
"#,
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.fails_with("could not connect with (secret)");
    assert!(p.out_exists("x"));
    assert!(!run.output.contains("db-s3cret-value"), "{}", run.output);
    assert!(!run.report.to_string().contains("db-s3cret-value"));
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
local d = require("data/web1").unseal()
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
    p.run(&["lint", "."]).ok();

    // A new host joins the shared file.
    let own = p.read("data/web1.cvl");
    p.add_host("web2").ok();
    p.run(&["secrets", "share", "data/smtp.cvl", "web2", "--yes"])
        .ok();
    assert_eq!(p.read("data/web1.cvl"), own, "its readers are the same");
    p.run_as("web2", &["secrets", "decrypt", "data/smtp.cvl"])
        .ok();
    p.run_as("web2", &["secrets", "decrypt", "data/web1.cvl"])
        .fails_with("cannot open");

    // Somebody else takes over, and the first is removed.
    let second = p.new_key("second");
    p.run(&["secrets", "admin", "add", "second", &second, "--yes"])
        .ok();
    p.run_as("second", &["secrets", "admin", "remove", "admin", "--yes"])
        .ok();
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
    p.run(&["secrets", "encrypt", "--to", file, "--file", &source])
        .ok();
    let second = p.new_key("second");
    p.run(&["secrets", "admin", "add", "second", &second, "--yes"])
        .ok();
    p.run_as("second", &["secrets", "decrypt", file]).ok();
    p.run(&["lint", "."]).ok();
    p.run(&["secrets", "admin", "remove", "second", "--yes"])
        .ok();
    p.run(&["lint", "."]).ok();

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
fn the_settings_of_the_machine_and_a_damaged_list() {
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

    let text = p.read("secrets.toml");
    p.write(
        "secrets.toml",
        &format!("<<<<<<< HEAD\n{text}>>>>>>> other\n"),
    );
    for args in [&["lint", "."][..], &["apply", "."]] {
        p.run_as("web1", args).fails_with("secrets.toml");
    }
}

#[test]
fn a_missing_value_beside_a_secret_does_not_show_it() {
    let p = fleet();
    p.write(
        "init.cvl",
        "local data = require(\"data/web1\").unseal()\nprint(`{data.db} {data.db}{data.x}{data.db}`)",
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.fails_with("init.cvl:2: a value in this text is nil: `...{nil}`");
    assert!(!run.output.contains(PLAIN), "{}", run.output);
    assert!(!run.report.to_string().contains(PLAIN));
}

/// Files that packages install can often be read by every user.
#[test]
fn a_secret_in_a_file_that_everyone_can_read_gives_a_warning() {
    let p = fleet();
    let web1 = |args: &[&str]| p.run_as("web1", args);
    let set_mode = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(p.root("out/app.conf"), mode).unwrap();
    };
    fs::write(p.root("out/app.conf"), "# as installed\n").unwrap();
    set_mode(0o644);
    let warning = "app.conf holds a secret, but every user can read it (mode 0644)";
    web1(&["apply", ".", "--check"]).ok().says(warning);
    web1(&["apply", "."]).ok().says(warning);
    assert_eq!(p.out_mode("app.conf"), 0o644);
    // Until someone says that it is right, or changes it.
    web1(&["apply", "."]).ok().says(warning);
    let quiet = |run: &common::Run| assert!(!run.ok().output.contains(warning), "{}", run.output);
    fs::write(p.root("out/app.conf"), "# as installed\n").unwrap();

    // A mode for one group is left as it is.
    set_mode(0o640);
    let run = web1(&["apply", "."]);
    assert_eq!(run.ok().counts(), (0, 1, 0, 0, 0));
    quiet(&run);
    assert_eq!(p.out_mode("app.conf"), 0o640);
    assert!(p.out("app.conf").contains(PLAIN));
    set_mode(0o644);

    let line = r#"
local db = require("data/web1").unseal().db
caravel.core.FileLine{ path = "OUT/app.conf", line = "again=" .. db }
"#;
    p.write("init.cvl", line);
    web1(&["apply", ".", "--check"]).ok().says(warning);
    web1(&["apply", "."]).ok().says(warning);
    // Only when it adds the line, as there is no way to say that it is right.
    quiet(&web1(&["apply", "."]));
    fs::write(p.root("out/app.conf"), "# as installed\n").unwrap();
    // Declaring the mode first helps, in check mode too.
    let file = r#"caravel.core.File{ path = "OUT/app.conf", mode = "0600" }"#;
    p.write("init.cvl", &format!("{file}\n{line}"));
    let check = web1(&["apply", ".", "--check"]);
    assert_eq!(check.ok().counts(), (0, 0, 2, 0, 0));
    quiet(&check);
    let run = web1(&["apply", "."]);
    assert_eq!(run.ok().counts(), (0, 2, 0, 0, 0));
    quiet(&run);
    assert_eq!(p.out_mode("app.conf"), 0o600);

    // Whoever really wants it can say so.
    p.write(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/app.conf", content = require("data/web1").unseal().db, mode = "0644" }"#,
    );
    quiet(&web1(&["apply", "."]));
    assert_eq!(p.out_mode("app.conf"), 0o644);
}

#[test]
fn a_secret_that_is_replaced_is_not_in_the_diff() {
    let p = fleet();
    p.run_as("web1", &["apply", "."]).ok();
    // A file that only some can read, as one with a secret should be.
    fs::set_permissions(p.root("out/app.conf"), fs::Permissions::from_mode(0o600)).unwrap();
    // Nothing here says any more that there was one.
    p.write(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/app.conf", content = "db=from a vault\n" }"#,
    );
    let shown = "not showing the diff of";
    let check = p.check();
    check.ok().says(shown);
    assert!(!check.output.contains(PLAIN), "{}", check.output);
    p.write(
        "init.cvl",
        r#"caravel.core.FileLine{ path = "OUT/app.conf", line = "db=x", match = "^db=" }"#,
    );
    let apply = p.run(&["apply", ".", "--diff"]);
    apply.ok().says(shown);
    assert!(!apply.output.contains(PLAIN), "{}", apply.output);
}

#[test]
fn a_key_that_others_can_read_or_that_is_damaged_is_reported() {
    let p = fleet();
    let key = p.key("web1");
    let warning = "every user can read the private key in";
    let run = p.run_as("web1", &["apply", ".", "--check"]);
    assert!(!run.ok().output.contains(warning), "{}", run.output);
    fs::set_permissions(&key, fs::Permissions::from_mode(0o644)).unwrap();
    p.run_as("web1", &["apply", ".", "--check"])
        .ok()
        .says(warning);
    fs::write(&key, "AGE-SECRET-KEY-1HALF\n").unwrap();
    p.run_as("web1", &["apply", "."])
        .fails_with(&format!("{}: ", key.display()));
}

#[test]
fn what_a_command_with_a_secret_prints_is_a_secret() {
    let p = fleet();
    p.write(
        "init.cvl",
        r#"
local db = require("data/web1").unseal().db
local r = caravel.core.Exec{ command = "echo $P | tr a-z- n-za-m_; echo ok; echo user-of-$P | tr a-z- n-za-m_ >&2", environment = { P = db } }
local plain = caravel.core.Exec{ command = "echo nothing special" }
print("it is " .. r.stdout .. r.stderr .. plain.stdout)
print(string.match(r.stdout, "^[^\n]*"))
caravel.core.File{ path = "OUT/f", content = r.stdout }
"#,
    );
    let run = p.run_as("web1", &["apply", ".", "--diff"]);
    run.ok()
        .says("holds a secret, but every user can read it")
        .says("nothing special");
    assert!(!run.output.contains("qo_f3peg_inyhr"), "{}", run.output);
    assert!(!run.report.to_string().contains("qo_f3peg_inyhr"));
}

#[test]
fn validate_goes_on_without_reading_a_secret_document() {
    let p = Project::new(&[]);
    p.secrets(&["web1"], "");
    p.edit(
        "data/web1.cvl",
        "return { doc = caravel.encrypt('{\"db\": {\"user\": \"blackbeard-l\", \"pin\": 98765}}'), hash = caravel.encrypt('$6$saltsalt$abcdef') }",
    )
    .ok();
    let code = r#"
local data = require("data/web1").unseal()
local doc = caravel.DECODE(data.doc)
print("user " .. doc.db.user, `pin {doc.db.pin + 1}`, string.upper(tostring(doc.db.user)))
for name in pairs(doc.db) do print(name) end
caravel.core.File{ path = "OUT/f", content = `u={doc.db.user}`, mode = doc.mode }
caravel.core.File{ path = "OUT/t", template = "templates/t", vars = { user = doc.db.user, all = doc.db } }
caravel.core.File{ path = "OUT/v", template = "templates/t", vars = doc.db }
caravel.core.User{ name = "blackbeard", password = data.hash, uid = doc.db.uid }
"#;
    p.write("templates/t", "hello\n");
    for decode in ["json.decode", "yaml.decode", "toml.decode"] {
        p.write("init.cvl", &code.replace("DECODE", decode));
        p.run_as("stranger", &["lint", "."]).ok();
    }
    // What does not depend on the secret is still checked.
    for (bad, why) in [
        (
            "caravel.core.File{ path = \"OUT/f\", contents = doc.db.user }",
            "unknown field",
        ),
        (
            "caravel.core.File{ path = \"f\", content = \"x\" }",
            "absolute",
        ),
    ] {
        p.write(
            "init.cvl",
            &format!("local doc = caravel.json.decode(require(\"data/web1\").unseal().doc)\n{bad}"),
        );
        p.run_as("stranger", &["lint", "."]).fails_with(why);
    }
}

#[test]
fn names_in_a_secret_document_are_not_hidden() {
    let p = Project::new(&[]);
    p.secrets(&["web1"], "");
    p.edit(
        "data/web1.cvl",
        "return { doc = caravel.encrypt('{\"user\": \"edward-teach\"}') }",
    )
    .ok();
    p.write(
        "init.cvl",
        "local doc = caravel.json.decode(require(\"data/web1\").unseal().doc)\nprint(\"the user is \" .. doc.user)",
    );
    p.run_as("web1", &["apply", "."])
        .ok()
        .says("the user is (secret)");
}

#[test]
fn short_values_give_a_warning() {
    let p = fleet();
    for (value, warning) in [
        (
            "abc",
            Some("a value in data/smtp.cvl is too short to be hidden"),
        ),
        (
            "1234567",
            Some("a value in data/smtp.cvl has fewer than 8 characters"),
        ),
        ("12345678", None),
    ] {
        let code = format!("return {{ password = caravel.encrypt(\"{value}\") }}");
        let run = p.edit("data/smtp.cvl", &code);
        run.ok().says("saved data/smtp.cvl");
        match warning {
            Some(warning) => _ = run.says(warning),
            None => assert!(!run.output.contains("warning"), "{}", run.output),
        }
        assert!(!run.output.contains(value), "{}", run.output);
    }
}

/// `web1` may read its secrets, and `db1` has the same project.
fn sealed(code: &str) -> Project {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", "")]);
    p.secrets(&["web1", "db1"], r#""data/word.cvl" = ["web1"]"#);
    p.edit(
        "data/web1.cvl",
        r#"return { port = 80, db = caravel.encrypt("db-s3cret-value"), deep = { list = { caravel.encrypt("deep-s3cret-value") } } }"#,
    )
    .ok();
    p.edit(
        "data/word.cvl",
        r#"return caravel.encrypt("word-s3cret-value")"#,
    )
    .ok();
    p.write("init.cvl", code);
    p
}

#[test]
fn every_host_can_read_what_is_no_secret() {
    let p = sealed(
        r#"local data = require("data/web1")
        caravel.core.File{ path = "OUT/port", content = `port {data.port} {data.missing == nil}` }"#,
    );
    p.run(&["lint"]).ok();
    for host in ["db1", "web1", "stranger"] {
        p.run_as(host, &["apply", "."]).ok();
        assert_eq!(p.out("port"), "port 80 true");
    }
    // The access is checked where the secrets are opened, before anything changes.
    p.write(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/first", content = "x" }
        local data = require("data/web1")
        data.unseal()
        print("after")"#,
    );
    p.run(&["lint"]).ok();
    let run = p.run_as("db1", &["apply", "."]);
    run.fails_with("init.cvl:3: your key cannot open data/web1.cvl, which is for: ");
    assert!(!run.output.contains("after") && !p.out_exists("first"));
    p.run_as("web1", &["apply", "."]).ok().says("after");
    assert!(p.out_exists("first"));
}

#[test]
fn unseal_opens_this_data_and_no_other() {
    let p = sealed(
        r#"local data = require("data/web1")
        local copy = table.clone(data)
        assert(data.unseal() == data and data.unseal() == data)
        assert(data.db == "db-s3cret-value" and data.deep.list[1] == "deep-s3cret-value")
        for key in pairs(data) do assert(key ~= "unseal") end
        assert(not pcall(function() return copy.db end) and copy.unseal().db == data.db)
        assert(not pcall(function() return require("data/web1").db end))
        local both = caravel.merge({ port = 1 }, require("data/web1"), { port = 2 })
        assert(both.port == 2 and not pcall(function() return both.db end))
        assert(both.unseal().db == data.db and both.deep.list[1] == data.deep.list[1])
        assert(require("data/web1").unseal().db == data.db)
        local changed = require("data/web1")
        changed.db = "mine"
        assert(changed.unseal().db == "mine")
        assert(require("data/word").unseal() == "word-s3cret-value")
        print("all good", data.db)"#,
    );
    let run = p.run_as("web1", &["apply", "."]);
    run.ok().says("all good\t(secret)");
    p.write("data/plain.cvl", "return { unseal = true }");
    p.write("init.cvl", r#"require("data/plain")"#);
    p.apply()
        .fails_with("data/plain.cvl has a value called `unseal`");
    p.write("data/plain.cvl", "return table.freeze({ port = 1 })");
    p.write("init.cvl", r#"assert(require("data/plain").port == 1)"#);
    p.apply().ok();
}

#[test]
fn reading_a_secret_that_was_not_opened_is_an_error() {
    let p = sealed("");
    p.write(
        "modules/m/Box.cvl",
        "export type Params = { port: number, db: string? }\nreturn function(p: Params) end",
    );
    p.write(
        "Caravel.toml",
        "[dependencies]\nm = { path = \"modules/m\" }",
    );
    for (code, wanted) in [
        (
            "if data.db then print('x') end",
            "init.cvl:2: db is a secret of data/web1.cvl that was not opened",
        ),
        ("local x = data.db == 'x'", "init.cvl:2: db is a secret"),
        (
            "local x = data['db'] or 'none'",
            "init.cvl:2: db is a secret",
        ),
        (
            "local x = caravel.merge({ a = 1 }, data).db",
            "init.cvl:2: db is a secret",
        ),
        (
            "local x = caravel.merge({ a = data }, {}).a.db",
            "init.cvl:2: db is a secret",
        ),
        // Without naming it, nothing may just leave it out.
        ("local x = caravel.json.encode(data)", "is a secret"),
        ("caravel.m.Box(data)", "is a secret"),
        ("caravel.m.Box.with{ port = 1 }(data)", "is a secret"),
        (
            "for _, value in pairs(data) do print(value) end",
            "is a secret",
        ),
        ("for _, value in data do print(value) end", "is a secret"),
        (
            "caravel.core.File{ path = 'OUT/x', template = 't.tmpl', vars = data }",
            "is a secret",
        ),
    ] {
        p.write(
            "init.cvl",
            &format!("local data = require(\"data/web1\")\n{code}"),
        );
        p.run_as("web1", &["apply", "."]).fails_with(wanted);
        p.run_as("db1", &["apply", "."]).fails_with(wanted);
        p.run(&["lint"]).fails_with(wanted);
    }
}

#[test]
fn a_secret_that_was_not_opened_cannot_be_used() {
    let p = sealed("");
    p.write("t.tmpl", "<%= x %>");
    let said = "was not opened";
    for (code, wanted) in [
        (
            "print(db)",
            "this is a secret of data/web1.cvl that was not opened; call `unseal()` on what `require` returned",
        ),
        ("local x = `a {db} b`", said),
        ("local x = 'a ' .. db", said),
        ("local x = db .. ' b'", said),
        ("local x = tostring(db)", said),
        ("local x = #db", said),
        ("local x = db:upper()", said),
        ("local x = string.upper(db)", said),
        ("local x = string.format('%s', db)", said),
        ("local x = db < 'x'", said),
        ("local x = db + 1", said),
        ("for _ in db do end", said),
        ("db.x = 1", said),
        (
            "local x = caravel.json.encode({ a = { db } })",
            "a is a secret of",
        ),
        ("local x = caravel.yaml.encode(db)", said),
        ("local x = caravel.json.decode(db)", said),
        ("local x = caravel.base64.encode(db)", said),
        ("local x = caravel.base64.decode(db)", said),
        ("local x = caravel.sha256(db)", said),
        ("local x = caravel.merge({}, db)", said),
        (
            "caravel.core.File{ path = 'OUT/x', content = db }",
            "File OUT/x at init.cvl:2: content is a secret of",
        ),
        (
            "caravel.core.File{ path = 'OUT/x', template = 't.tmpl', vars = { x = db } }",
            "vars.x is a secret of",
        ),
        (
            "caravel.core.Exec{ command = { 'echo', db } }",
            "command is a secret of",
        ),
        (
            "caravel.core.Exec{ command = 'true', environment = { P = db } }",
            "environment.P is a secret of",
        ),
        (
            "caravel.core.File.with{ content = db }",
            "content is a secret of",
        ),
        ("caravel.core.File.get{ path = db }", "path is a secret of"),
    ] {
        p.write(
            "init.cvl",
            &format!("local db = require(\"data/web1\").deep.list[1]\n{code}"),
        );
        let wanted = wanted.replace("OUT", p.root("out").to_str().unwrap());
        // Also for whoever may read it, and without any key.
        p.run_as("web1", &["apply", "."]).fails_with(&wanted);
        p.run_as("db1", &["apply", "."]).fails_with(&wanted);
        p.run(&["lint"]).fails_with(&wanted);
        assert!(!p.out_exists("x"));
    }
}
