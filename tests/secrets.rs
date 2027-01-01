//! The life of a project with secrets, driven through the real command line.

mod common;

use std::fs;
use std::ops::Deref;

use common::Project;

/// A project with an admin, two hosts with their own data files, and one shared file.
struct Fixture(Project);

impl Deref for Fixture {
    type Target = Project;

    fn deref(&self) -> &Project {
        &self.0
    }
}

impl Fixture {
    fn new() -> Self {
        let project = Project::new(&[("init.cvl", "")]);
        project.secrets(&["web1", "db1"], "\"data/smtp.cvl\" = [\"web1\", \"db1\"]");
        Self(project)
    }

    fn filled() -> Self {
        let f = Self::new();
        for (file, value) in [("web1", "web"), ("db1", "db"), ("smtp", "smtp")] {
            let code = format!("return {{ password = caravel.encrypt(\"{value}-hunter2\") }}");
            f.edit(&format!("data/{file}.cvl"), &code).ok();
        }
        f
    }

    /// What a command that has to succeed prints, without its messages.
    fn ok(&self, who: &str, args: &[&str]) -> String {
        let output = self.command_as(who, args).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        self.finished(output).ok();
        stdout
    }

    fn fails(&self, who: &str, args: &[&str]) -> String {
        let run = self.run_as(who, args);
        assert!(!run.success, "{args:?} should fail");
        run.output
    }

    fn can_read(&self, who: &str, file: &str) -> bool {
        let run = self.run_as(who, &["secrets", "decrypt", file]);
        run.success && run.output.contains("hunter2")
    }
}

#[test]
fn each_host_reads_only_its_own_and_shared_files() {
    let f = Fixture::filled();
    assert!(!f.read("data/web1.cvl").contains("web-hunter2"));
    assert!(f.read("data/web1.cvl").contains("caravel.secret("));
    for (who, file, allowed) in [
        ("admin", "data/db1.cvl", true),
        ("web1", "data/web1.cvl", true),
        ("web1", "data/smtp.cvl", true),
        ("web1", "data/db1.cvl", false),
        ("db1", "data/web1.cvl", false),
    ] {
        assert_eq!(f.can_read(who, file), allowed, "{who} {file}");
    }
    f.ok("admin", &["lint", "."]);
}

#[test]
fn editing_leaves_unchanged_values_alone() {
    let f = Fixture::new();
    f.edit(
        "data/web1.cvl",
        "return { a = caravel.encrypt(\"first-hunter2\"), b = caravel.encrypt(\"second\") }",
    )
    .ok();
    let before = f.read("data/web1.cvl");
    f.edit(
        "data/web1.cvl",
        "return { a = caravel.encrypt(\"first-hunter2\"), b = caravel.encrypt(\"changed\") }",
    )
    .ok();
    let after = f.read("data/web1.cvl");
    let first = |s: &str| s.split("caravel.secret(").nth(1).unwrap().to_string();
    assert_eq!(first(&before), first(&after));
    assert_ne!(before, after);
}

/// The secrets in a file, without the call that has its key.
fn values(code: &str) -> &str {
    &code[code.find("return").unwrap()..]
}

#[test]
fn a_new_reader_changes_no_value_and_a_removed_one_all_of_them() {
    let f = Fixture::filled();
    let before = f.read("data/smtp.cvl");
    f.add_host("web2").ok();
    f.change_secrets("[\"web1\", \"db1\"]", "[\"web1\", \"db1\", \"web2\"]");
    f.change_secrets("[\"web1\", \"db1\", \"web2\"]", "[\"web1\", \"db1\"]");
    f.ok("admin", &["lint", "."]);
    f.run(&["secrets", "share", "data/smtp.cvl", "web2", "--yes"])
        .ok()
        .says("+ web2  (already: db1, web1)");
    for who in ["web2", "web1", "db1", "admin"] {
        assert!(f.can_read(who, "data/smtp.cvl"), "{who}");
    }
    let shared = f.read("data/smtp.cvl");
    assert_ne!(shared, before);
    assert_eq!(values(&shared), values(&before), "the values stay");

    // web1 is compromised: it keeps a copy of everything it could read.
    f.run(&["secrets", "host", "remove", "web1", "--yes"])
        .ok()
        .says("warning: web1 could read the secrets in these files")
        .says("  data/smtp.cvl")
        .says("  data/web1.cvl")
        .says("took web1 out of the lists of: data/smtp.cvl");
    let after = f.read("data/smtp.cvl");
    assert_ne!(values(&after), values(&shared), "encrypted again");
    assert!(f.can_read("db1", "data/smtp.cvl"));
    assert!(!f.can_read("web1", "data/smtp.cvl") && !f.can_read("web1", "data/web1.cvl"));
    assert!(!f.read("secrets.toml").contains("web1"));
    f.ok("admin", &["lint", "."]);
    // With the key that it kept, the new values stay closed to it.
    let with_old_key = shared.replace(values(&shared), values(&after));
    f.write("data/smtp.cvl", &with_old_key);
    f.change_secrets(
        "[hosts]\n",
        &format!("[hosts]\nweb1 = \"{}\"\n", f.new_key("web1")),
    );
    let shown = f.fails("web1", &["secrets", "decrypt", "data/smtp.cvl"]);
    assert!(
        shown.contains(
            "encrypted for the key of another file, or for one that this file had before"
        ),
        "{shown}"
    );
}

/// What is in the repository is the format of `age`, which other programs know too.
#[test]
fn the_call_is_at_the_top_and_stays_as_it_is() {
    let f = Fixture::filled();
    let text = f.read("data/web1.cvl");
    assert!(
        text.starts_with("caravel.unlock{\n  key  = \"YWdl"),
        "{text}"
    );
    assert!(text.contains("\",\n  hash = \""), "{text}");
    assert!(text.contains("\",\n}\n\nreturn"), "{text}");
    // Nobody has to look at it while editing.
    let shown = f.ok("admin", &["secrets", "decrypt", "data/web1.cvl"]);
    assert!(!shown.contains("unlock"), "{shown}");

    // Comments and directives.
    f.edit(
        "data/web1.cvl",
        "--!strict\n-- The app.\nlocal x = 1\nreturn { p = caravel.encrypt(\"hunter2\") }",
    )
    .ok();
    let text = f.read("data/web1.cvl");
    assert!(text.starts_with("--!strict\ncaravel.unlock{"), "{text}");
    assert!(text.contains("}\n\n-- The app.\nlocal x = 1\n"), "{text}");
    f.edit(
        "data/web1.cvl",
        "--!strict\n-- The app.\nlocal x = 2\nreturn { p = caravel.encrypt(\"hunter2\") }",
    )
    .ok();
    assert_eq!(f.read("data/web1.cvl"), text.replace("x = 1", "x = 2"));
    assert!(f.can_read("web1", "data/web1.cvl"));

    // Without any secret, it is of no use.
    f.edit("data/web1.cvl", "return { port = 80 }").ok();
    assert_eq!(f.read("data/web1.cvl"), "return { port = 80 }\n");
    f.ok("admin", &["lint", "."]);
}

/// Any change to it is a mistake, and no reason to guess.
#[test]
fn a_damaged_call_is_explained() {
    let f = Fixture::filled();
    let good = f.read("data/web1.cvl");
    let hash = good.find("  hash").unwrap();
    let end = good.find("}\n").unwrap();
    let call = &good[..end + 2];
    for (bad, says) in [
        (values(&good).to_string(), "no caravel.unlock with the key"),
        (
            good.replace(&good[hash..end], ""),
            "line 1: caravel.unlock is not as Caravel wrote it",
        ),
        (format!("{call}{good}"), "there is a second caravel.unlock"),
        (good.replace("\"YWdl", "\"YW.l"), "is damaged"),
    ] {
        f.write("data/web1.cvl", &bad);
        f.write("init.cvl", "print(require(\"data/web1\").password)");
        let shown = f.fails("admin", &["lint", "."]);
        assert!(shown.contains(says), "{shown}");
        for args in [
            &["secrets", "decrypt", "data/web1.cvl"][..],
            &["secrets", "edit", "data/web1.cvl"],
        ] {
            f.fails("admin", args);
        }
        assert_eq!(f.read("data/web1.cvl"), bad);
    }
}

/// The key goes with the file, so only the readers may be others.
#[test]
fn a_file_can_be_renamed() {
    let f = Fixture::filled();
    let text = f.read("data/smtp.cvl");
    f.remove("data/smtp.cvl");
    f.write("data/common.cvl", &text);
    assert!(f.can_read("web1", "data/common.cvl"));
    f.ok("admin", &["lint", "."]);
    f.remove("data/common.cvl");
    f.write("data/db1.cvl", &text);
    let shown = f.fails("admin", &["lint", "."]);
    assert!(
        shown.contains(
            "data/db1.cvl can be read by others than secrets.toml says: run `caravel secrets rekey`"
        ),
        "{shown}"
    );
    f.rekey().ok().says("now only for: db1");
    assert!(f.can_read("db1", "data/db1.cvl") && !f.can_read("web1", "data/db1.cvl"));
    f.ok("admin", &["lint", "."]);
}

#[test]
fn apply_uses_secrets_without_showing_them() {
    let f = Fixture::filled();
    let out = f.root("out").display().to_string();
    fs::write(
        f.root("repo/init.cvl"),
        format!(
            r#"
local data = require("data/web1").unseal()
local smtp = require("data/smtp").unseal()
print("password is " .. data.password)
caravel.core.File{{ path = "{out}.conf", content = `p={{data.password}} s={{smtp.password}}` }}
caravel.core.Exec{{ command = "echo " .. data.password .. " >&2; exit 1" }}
"#
        ),
    )
    .unwrap();
    let run = f.run_as("web1", &["apply", ".", "--diff"]);
    let (shown, report) = (run.output, run.report.to_string());
    assert!(report.contains("conf"), "{report}");
    assert!(shown.contains("password is (secret)"), "{shown}");
    for text in [&shown, &report] {
        assert!(!text.contains("hunter2"), "{text}");
    }
    let conf = format!("{out}.conf");
    assert_eq!(
        fs::read_to_string(&conf).unwrap(),
        "p=web-hunter2 s=smtp-hunter2"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(&conf).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644, "without a mode, it is as for any file");

    // Another host cannot run web1's data.
    let denied = f.fails("db1", &["apply", ".", "--check"]);
    assert!(denied.contains("cannot open data/web1.cvl"), "{denied}");
}

/// `systemctl show` tells every user what a timer runs.
#[test]
fn a_timer_refuses_a_secret() {
    let f = Fixture::filled();
    fs::write(
        f.root("repo/init.cvl"),
        r#"caravel.core.Timer{
  name = "report",
  command = "curl -u me:" .. require("data/web1").unseal().password .. " https://example.org",
  schedule = "daily",
}"#,
    )
    .unwrap();
    let out = f.fails("web1", &["apply", ".", "--check"]);
    assert!(out.contains("must not hold a secret"), "{out}");
    assert!(!out.contains("hunter2"), "{out}");
}

#[test]
fn encrypted_files_and_pasted_values() {
    let f = Fixture::new();
    fs::write(
        f.root("tls.key"),
        "-----BEGIN KEY-----\nhunter2hunter2\n-----END KEY-----\n",
    )
    .unwrap();
    let source = f.root("tls.key").display().to_string();
    let destination = "data/web1/tls.key.age";
    f.ok(
        "admin",
        &["secrets", "encrypt", "--to", destination, "--file", &source],
    );
    assert!(f.can_read("web1", destination));
    assert!(!f.can_read("db1", destination));

    let line = f.ok(
        "admin",
        &[
            "secrets",
            "encrypt",
            "--to",
            "data/db1.cvl",
            "--string",
            "pasted-hunter2",
        ],
    );
    // The file has the key for it.
    let made = f.read("data/db1.cvl");
    assert!(made.starts_with("caravel.unlock{"), "{made}");
    f.write(
        "data/db1.cvl",
        &made.replace(
            "return {\n",
            &format!("return {{\n  p = caravel.secret({}),\n", line.trim()),
        ),
    );
    assert!(
        line.starts_with('"') && line.trim().ends_with('"'),
        "{line}"
    );
    assert!(f.can_read("db1", "data/db1.cvl"));
    f.ok("admin", &["lint", "."]);

    let out = f.root("copied").display().to_string();
    fs::write(
        f.root("repo/init.cvl"),
        format!(r#"caravel.core.File{{ path = "{out}", source = "{destination}" }}"#),
    )
    .unwrap();
    let shown = f.ok("web1", &["apply", ".", "--diff"]);
    assert!(!shown.contains("hunter2"), "{shown}");
    assert_eq!(
        fs::read(&out).unwrap(),
        fs::read(f.root("tls.key")).unwrap()
    );
}

/// A file that was changed by hand in `secrets.toml` is for the old readers until somebody runs `rekey`.
#[test]
fn a_change_by_hand_waits_for_a_rekey() {
    let f = Fixture::filled();
    f.change_secrets("[\"web1\", \"db1\"]", "[\"db1\"]");
    let shown = f.fails("admin", &["lint", "."]);
    assert!(
        shown.contains("data/smtp.cvl can be read by others than secrets.toml says"),
        "{shown}"
    );
    assert!(f.can_read("web1", "data/smtp.cvl"));
    let before = f.read("data/smtp.cvl");
    assert!(f.fails("admin", &["secrets", "rekey"]).contains("--yes"));
    assert_eq!(f.read("data/smtp.cvl"), before);
    f.rekey()
        .ok()
        .says("now only for: db1")
        .says("change the passwords in it too");
    // Nobody knows who was taken out, so the values are encrypted again.
    assert_ne!(values(&f.read("data/smtp.cvl")), values(&before));
    assert!(f.can_read("db1", "data/smtp.cvl"));
    assert!(!f.can_read("web1", "data/smtp.cvl"));
    f.rekey().ok().says("already");
}

#[test]
fn a_short_secret_still_makes_a_file_sensitive() {
    let f = Fixture::new();
    f.edit("data/web1.cvl", "return { pin = caravel.encrypt(\"%+\") }")
        .ok();
    let out = f.root("pin").display().to_string();
    fs::write(
        f.root("repo/init.cvl"),
        format!(
            r#"caravel.core.File{{ path = "{out}", content = "pin=" .. require("data/web1").unseal().pin }}"#
        ),
    )
    .unwrap();
    let shown = f.ok("web1", &["apply", ".", "--diff"]);
    // Not letters or digits, as those can be in the name of the temporary folder.
    assert!(!shown.contains("%+"), "{shown}");
}

/// An editor that does not wait must not get the untouched template saved for it.
#[test]
fn nothing_is_saved_when_the_editor_returns_without_changes() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let script = f.root("editor.sh");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let run = f.run(&["secrets", "edit", "data/web1.cvl"]);
    run.ok().says("was not written").says("--wait");
    assert!(!f.root("repo/data/web1.cvl").exists());
}

/// A closed terminal or a `kill` must not leave the decrypted file behind.
#[test]
fn a_signal_while_editing_deletes_the_decrypted_file() {
    use nix::sys::signal::{Signal, kill};
    use std::time::{Duration, Instant};

    let wait = |what: &str, done: &mut dyn FnMut() -> bool| {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let f = Fixture::new();
    f.edit(
        "data/web1.cvl",
        "return { p = caravel.encrypt(\"hunter2\") }",
    )
    .ok();
    let opened = f.root("opened");
    // An editor that stays open for as long as it has something to edit.
    let script = format!(
        "echo \"$1\" >'{0}.new'; mv '{0}.new' '{0}'\nwhile [ -e \"$1\" ]; do sleep 0.05; done\n",
        opened.display()
    );
    fs::write(f.root("editor.sh"), script).unwrap();
    for signal in [Signal::SIGHUP, Signal::SIGTERM] {
        let _ = fs::remove_file(&opened);
        let mut child = f
            .command_as("admin", &["secrets", "edit", "data/web1.cvl"])
            .spawn()
            .unwrap();
        let pid = nix::unistd::Pid::from_raw(child.id().try_into().unwrap());
        wait("the editor did not open", &mut || opened.exists());
        let scratch = fs::read_to_string(&opened).unwrap();
        let scratch = std::path::Path::new(scratch.trim());
        assert!(fs::read_to_string(scratch).unwrap().contains("hunter2"));

        // Ctrl-C belongs to the editor.
        kill(pid, Signal::SIGINT).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none() && scratch.exists());

        kill(pid, signal).unwrap();
        wait("still running", &mut || child.try_wait().unwrap().is_some());
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(128 + signal as i32));
        assert!(!scratch.parent().unwrap().exists(), "{signal} left it");
    }
}

#[test]
fn a_secret_pasted_from_another_file_does_not_open() {
    let f = Fixture::filled();
    let own = f.read("data/web1.cvl");
    let other = f.read("data/db1.cvl");
    let mixed = own.replace(values(&own), values(&other));
    f.write("data/web1.cvl", &mixed);
    for (who, args) in [
        ("nobody", &["lint", "."][..]),
        ("admin", &["secrets", "decrypt", "data/web1.cvl"]),
        ("web1", &["secrets", "decrypt", "data/web1.cvl"]),
        ("admin", &["secrets", "host", "remove", "web1", "--yes"]),
    ] {
        let shown = f.fails(who, args);
        assert!(
            shown.contains(
                "data/web1.cvl holds a secret that was encrypted for the key of another file"
            ),
            "{shown}"
        );
    }
    assert_eq!(f.read("data/web1.cvl"), mixed, "nothing was written");
    assert!(f.read("secrets.toml").contains("web1 ="));
}

/// One adds an admin, and the other takes a host out. Git takes the new values, and asks only about the call.
#[test]
fn after_a_merge_the_side_that_took_somebody_out_opens_the_secrets() {
    let f = Fixture::filled();
    let file = "data/smtp.cvl";
    let before = (f.read("secrets.toml"), f.read(file));
    let mary = f.new_key("mary");
    f.run(&["secrets", "admin", "add", "mary", &mary, "--yes"])
        .ok();
    let ours = f.read(file);
    f.write("secrets.toml", &before.0);
    f.write(file, &before.1);
    f.run(&["secrets", "host", "remove", "db1", "--yes"]).ok();
    let theirs = f.read(file);
    f.change_secrets("[admins]\n", &format!("[admins]\nmary = \"{mary}\"\n"));
    f.write("data/web1.cvl", "return {}\n");
    f.write("data/db1.cvl", "return {}\n");

    let call = |text: &str| text[..text.find("return").unwrap()].to_string();
    f.write(file, &theirs.replace(&call(&theirs), &call(&ours)));
    for args in [&["lint", "."][..], &["secrets", "rekey", "--yes"]] {
        let shown = f.fails("admin", args);
        assert!(
            shown.contains("After a merge, take the caravel.unlock of the other side"),
            "{shown}"
        );
    }
    f.write(file, &theirs);
    f.rekey().ok();
    f.ok("admin", &["lint", "."]);
    for who in ["admin", "mary", "web1"] {
        assert!(f.can_read(who, file), "{who}");
    }
    assert!(!f.can_read("db1", file));
}

/// Two people add a host at the same time. Git wants to know whose lines to keep.
#[test]
fn either_side_of_a_merge_can_be_kept() {
    let f = Fixture::filled();
    let file = "data/common.cvl";
    f.edit(file, "return { p = caravel.encrypt(\"common-hunter2\") }")
        .ok();
    let before = (f.read("secrets.toml"), f.read(file));
    f.add_host("web2").ok();
    let ours = f.read(file);
    f.write("secrets.toml", &before.0);
    f.write(file, &before.1);
    f.add_host("web3").ok();
    // Both hosts, and the key of one side.
    f.change_secrets(
        "[hosts]\n",
        &format!("[hosts]\nweb2 = \"{}\"\n", f.new_key("web2")),
    );
    let theirs = f.read(file);
    // The key of one side with the hash of the other is out of date too.
    let hash = |text: &str| text.split('"').nth(3).unwrap().to_string();
    let mixed = ours.replace(&hash(&ours), &hash(&theirs));
    for side in [&ours, &theirs, &mixed] {
        f.write(file, side);
        f.fails("admin", &["lint", "."]);
        f.rekey().ok();
        for who in ["web1", "web2", "web3", "admin"] {
            assert!(f.can_read(who, file), "{who}");
        }
        f.ok("admin", &["lint", "."]);
    }
}

#[test]
fn no_spelling_of_encrypt_is_saved_as_plain_text() {
    let f = Fixture::new();
    f.edit(
        "data/web1.cvl",
        r#"return {
  a = "a--b", b = caravel.encrypt("hunter2-one"),
  c = caravel.encrypt "hunter2-two",
  d = caravel.encrypt[[hunter2-three]],
}"#,
    )
    .ok();
    let saved = f.read("data/web1.cvl");
    assert!(!saved.contains("hunter2"), "{saved}");
    assert_eq!(saved.matches("caravel.secret(").count(), 3);
    let shown = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert_eq!(shown.matches("hunter2").count(), 3, "{shown}");

    // What cannot be encrypted is not saved, and does not pass validation.
    let odd = "local e = caravel.encrypt\nreturn { p = e(\"hunter2\") }\n";
    fs::write(
        f.root("editor.sh"),
        format!("#!/bin/sh\ncat > \"$1\" <<'END'\n{odd}END\n"),
    )
    .unwrap();
    let message = f.fails("admin", &["secrets", "edit", "data/web1.cvl"]);
    assert!(
        message.contains("was not saved") && message.contains("line 1"),
        "{message}"
    );
    assert_eq!(f.read("data/web1.cvl"), saved);
    fs::write(f.root("repo/data/web1.cvl"), odd).unwrap();
    f.fails("admin", &["lint", "."]);
}

#[test]
fn encrypt_does_every_waiting_value_or_none() {
    let f = Fixture::filled();
    let nothing = f.ok("admin", &["secrets", "encrypt"]);
    assert!(nothing.contains("nothing is waiting"), "{nothing}");
    let write = |name: &str, text: &str| fs::write(f.root("repo").join(name), text).unwrap();
    let kept = f.read("data/web1.cvl");
    let call = &kept[..kept.find("return").unwrap()];
    let kept = values(&kept).split('"').nth(1).unwrap();
    let web1 = format!(
        "{call}return {{ password = caravel.secret(\"{kept}\"), -- mine\n  a = caravel.encrypt(\"one-hunter2\"), b = caravel.encrypt \"two-hunter2\" }}\n"
    );
    write("data/web1.cvl", &web1);
    let smtp = "return { password = caravel.encrypt(\"new-hunter2\") }\n";
    write("data/smtp.cvl", smtp);

    // One file that cannot be understood stops all of it.
    for bad in ["return caravel.encrypt(x)", "local e = caravel.encrypt"] {
        write("other.cvl", bad);
        assert!(
            f.fails("admin", &["secrets", "encrypt"])
                .contains("other.cvl")
        );
        assert_eq!(f.read("data/web1.cvl"), web1);
        assert_eq!(f.read("data/smtp.cvl"), smtp);
    }

    // Naming a file leaves the others alone.
    let out = f.ok("admin", &["secrets", "encrypt", "data/web1.cvl"]);
    assert!(
        out.contains("2 values encrypted, can be read by: web1"),
        "{out}"
    );
    let saved = f.read("data/web1.cvl");
    assert!(saved.contains(kept) && saved.contains("-- mine"), "{saved}");
    assert!(!saved.contains("hunter2"), "{saved}");
    let shown = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert_eq!(shown.matches("hunter2").count(), 3, "{shown}");
    assert_eq!(f.read("data/smtp.cvl"), smtp);

    fs::remove_file(f.root("repo/other.cvl")).unwrap();
    f.ok("admin", &["secrets", "encrypt"]);
    assert!(f.can_read("db1", "data/smtp.cvl"));
    f.ok("admin", &["lint", "."]);
}

/// Saving without a change must be enough to encrypt what was waiting.
#[test]
fn editing_encrypts_values_that_were_waiting() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    fs::create_dir(f.root("repo/data")).unwrap();
    fs::write(
        f.root("repo/data/web1.cvl"),
        "return { p = caravel.encrypt(\"hunter2\") }\n",
    )
    .unwrap();
    let script = f.root("editor.sh");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    f.ok("admin", &["secrets", "edit", "data/web1.cvl"]);
    assert!(!f.read("data/web1.cvl").contains("hunter2"));
    assert!(f.can_read("web1", "data/web1.cvl"));
}

/// No list names the file, which is a mistake or for a host that is still to come.
#[test]
fn a_file_for_no_host_gives_a_warning() {
    let f = Fixture::new();
    let warning = "warning: no host can read data/web7.cvl yet";
    f.edit("data/web7.cvl", "return caravel.encrypt(\"hunter2\")")
        .ok()
        .says("can be read by: admins only\n")
        .says(warning);
    f.run(&["lint", "."]).ok().says(warning);
    assert!(f.can_read("admin", "data/web7.cvl"));
    assert!(!f.can_read("web1", "data/web7.cvl"));
    f.add_host("web7").ok().says("data/web7.cvl").says("+ web7");
    assert!(f.can_read("web7", "data/web7.cvl"));
    assert!(!f.run(&["lint", "."]).ok().output.contains(warning));
}

/// Many templates for `.gitignore` have names such as this one.
#[test]
fn git_must_not_ignore_the_list() {
    let f = Fixture::filled();
    common::git(&f.root("repo"), &["init", "-q"]);
    f.ok("admin", &["lint", "."]);
    f.write(".gitignore", "secrets.*\n");
    let shown = f.fails("admin", &["lint", "."]);
    assert!(
        shown.contains("git ignores secrets.toml, which has to be committed"),
        "{shown}"
    );
}

#[test]
fn mistakes_are_explained() {
    let f = Fixture::new();
    fs::write(
        f.root("repo/init.cvl"),
        "local x = caravel.encrypt(\"oops\")",
    )
    .unwrap();
    let message = f.fails("admin", &["apply", "."]);
    assert!(message.contains("not encrypted yet"), "{message}");
    let message = f.fails("admin", &["lint", "."]);
    assert!(message.contains("not encrypted yet"), "{message}");

    // What the commands refuse is refused when it is written by hand, too.
    let f = Fixture::filled();
    let good = f.read("secrets.toml");
    let (admin, web1, new) = (f.new_key("admin"), f.new_key("web1"), f.new_key("new"));
    for (group, line, says) in [
        (
            "hosts",
            format!("web2 = \"{admin}\""),
            "\"admin\" in [admins]: that is the key of web2, in [hosts]",
        ),
        (
            "hosts",
            format!("web2 = \"{web1}\""),
            "that is the key of web",
        ),
        (
            "admins",
            format!("mary = \"{web1}\""),
            "that is the key of web1, in [hosts]",
        ),
        (
            "admins",
            format!("web1 = \"{new}\""),
            "web1 is in [hosts] in secrets.toml already",
        ),
        (
            "hosts",
            format!("common = \"{new}\""),
            "no host can be called common",
        ),
        (
            "hosts",
            format!("\"web9.example.com\" = \"{new}\""),
            "a host goes by its short name",
        ),
        (
            "admins",
            format!("\"a/b\" = \"{new}\""),
            "the name of an admin has only",
        ),
        (
            "hosts",
            "web2 = \"AGE-SECRET-KEY-1ABCDEF\"".into(),
            "that is a private key",
        ),
    ] {
        let table = format!("[{group}]\n");
        f.write(
            "secrets.toml",
            &good.replace(&table, &format!("{table}{line}\n")),
        );
        for args in [&["lint", "."][..], &["secrets", "status"]] {
            let shown = f.fails("admin", args);
            assert!(
                shown.contains(says) && !shown.contains("1ABCDEF"),
                "{shown}"
            );
        }
    }
    // These can be for something that is still to come.
    f.write(
        "secrets.toml",
        &good.replace("[files]\n", "[files]\n\"data/stmp.cvl\" = [\"@later\"]\n"),
    );
    f.run(&["lint", "."])
        .ok()
        .says("warning: data/stmp.cvl is shared in [files] in secrets.toml, but is not there")
        .says("warning: data/stmp.cvl: there is no tag \"later\"");
}

/// Was a bug: the new password was for the one who was taken out too, and the message said that it was not.
#[test]
fn nothing_new_is_written_for_those_who_were_taken_out() {
    let f = Fixture::filled();
    let file = "data/smtp.cvl";
    f.change_secrets("[\"web1\", \"db1\"]", "[\"db1\"]");
    let old = f.read(file);
    let waiting = old.replace(
        "return {",
        "return { new = caravel.encrypt(\"new-hunter2\"),",
    );
    let says = "data/smtp.cvl is still encrypted for others than secrets.toml says: run `caravel secrets rekey` first";
    let opened = f.root("opened");
    for (code, args) in [
        (&old, &["secrets", "edit", file][..]),
        (
            &old,
            &[
                "secrets",
                "encrypt",
                "--to",
                file,
                "--string",
                "new-hunter2",
            ],
        ),
        (&waiting, &["secrets", "encrypt"]),
        (&waiting, &["secrets", "encrypt", file]),
    ] {
        fs::write(f.root("repo").join(file), code).unwrap();
        fs::write(
            f.root("editor.sh"),
            format!("#!/bin/sh\ntouch {}\n", opened.display()),
        )
        .unwrap();
        let shown = f.fails("admin", args);
        assert!(
            shown.contains(says) && !shown.contains("can be read by:"),
            "{shown}"
        );
        assert_eq!(&f.read(file), code);
        assert!(!opened.exists(), "the editor was opened");
    }
    f.rekey().ok();
    f.ok("admin", &["secrets", "encrypt"]);
    assert!(f.can_read("db1", file) && !f.can_read("web1", file));

    // The list changes while the editor is open.
    let before = f.read(file);
    let script = format!(
        "#!/bin/sh\nsed -i 's/\\[\"db1\"\\]/[\"web1\"]/' {}\ncat > \"$1\" <<'END'\nreturn {{ p = caravel.encrypt(\"late-hunter2\") }}\nEND\n",
        f.root("repo/secrets.toml").display()
    );
    fs::write(f.root("editor.sh"), script).unwrap();
    let shown = f.fails("admin", &["secrets", "edit", file]);
    assert!(shown.contains(says), "{shown}");
    assert_eq!(f.read(file), before);
}

/// Somebody who can change the repository adds a key of their own. No secret may be for them before `rekey` has shown it.
#[test]
fn nothing_new_is_written_for_somebody_who_was_slipped_in() {
    let f = Fixture::filled();
    let admin = "[admins]\n";
    let key = f.new_key("mallory");
    f.change_secrets(admin, &format!("{admin}mallory = \"{key}\"\n"));
    fs::write(f.root("repo/plain.txt"), "hunter2-hunter2").unwrap();
    let value = "return caravel.encrypt(\"hunter2-hunter2\")\n";
    let (code, file) = ("data/new.cvl", "data/new.age");
    let edit = f.edit(code, value);
    let text = [
        "secrets",
        "encrypt",
        "--to",
        code,
        "--string",
        "hunter2-hunter2",
    ];
    let whole = ["secrets", "encrypt", "--to", file, "--file", "plain.txt"];
    let says =
        "is still encrypted for others than secrets.toml says: run `caravel secrets rekey` first";
    edit.fails_with(says);
    for args in [&text[..], &whole] {
        assert!(f.fails("admin", args).contains(says));
        assert!(!f.root("repo").join(code).exists() && !f.root("repo").join(file).exists());
    }
    fs::write(f.root("repo").join(code), value).unwrap();
    for args in [&["secrets", "encrypt"][..], &["secrets", "encrypt", code]] {
        assert!(f.fails("admin", args).contains(says));
        assert_eq!(f.read(code), value);
    }
    f.rekey()
        .ok()
        .says("admins, who can read every file: admin, mallory\n");
    f.ok("admin", &["secrets", "encrypt"]);
}

/// As in the guide: a program supplies the value.
#[test]
fn a_script_can_pipe_in_a_value() {
    let f = Fixture::new();
    let mut command = f.command_as("admin", &["secrets", "encrypt", "--to", "data/web1.cvl"]);
    fs::write(f.root("value"), "a+b/c=\n").unwrap();
    command.stdin(fs::File::open(f.root("value")).unwrap());
    let out = command.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let value = String::from_utf8(out.stdout).unwrap();
    let made = f.read("data/web1.cvl");
    let code = made.replace(
        "return {\n",
        &format!("return {{\n  p = caravel.secret({}),\n", value.trim()),
    );
    f.write("data/web1.cvl", &code);
    let plain = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert!(plain.contains("caravel.encrypt(\"a+b/c=\")"), "{plain}");
}
