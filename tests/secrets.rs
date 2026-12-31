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

    fn add_host(&self, host: &str) {
        let hosts = format!("[secrets.hosts]\n{host} = \"{}\"\n", self.new_key(host));
        let config = self.read("Caravel.toml");
        self.write("Caravel.toml", &config.replace("[secrets.hosts]\n", &hosts));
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
    let first = |s: &str| s.split('"').nth(1).unwrap().to_string();
    assert_eq!(first(&before), first(&after));
    assert_ne!(before, after);
}

#[test]
fn a_new_reader_gets_the_key_and_a_removed_one_a_file_that_it_cannot_open() {
    let f = Fixture::filled();
    let value = f.read("data/smtp.cvl");

    f.add_host("web2");
    let config = f
        .read("Caravel.toml")
        .replace("[\"web1\", \"db1\"]", "[\"web1\", \"db1\", \"web2\"]");
    f.write("Caravel.toml", &config);
    let lint = f.fails("admin", &["lint", "."]);
    assert!(lint.contains("web2 is new in [secrets.hosts], which is not applied yet"));
    // Granting access needs confirmation.
    assert!(f.fails("admin", &["secrets", "rekey"]).contains("--yes"));
    assert!(!f.can_read("web2", "data/smtp.cvl"));
    f.rekey().ok();
    assert!(f.can_read("web2", "data/smtp.cvl"));
    assert!(f.can_read("web1", "data/smtp.cvl"));
    assert_eq!(f.read("data/smtp.cvl"), value, "the values stay");

    // web1 is compromised: it keeps a copy of everything it could read.
    let old_lock = f.read("secrets.lock");
    let config: String = f
        .read("Caravel.toml")
        .lines()
        .filter(|l| !l.starts_with("web1 ="))
        .map(|l| l.replace("[\"web1\", ", "[") + "\n")
        .collect();
    f.write("Caravel.toml", &config);
    f.remove("data/web1.cvl");
    f.rekey().ok();
    assert_ne!(f.read("data/smtp.cvl"), value, "encrypted again");
    assert!(f.can_read("db1", "data/smtp.cvl"));
    assert!(!f.can_read("web1", "data/smtp.cvl"));
    assert!(!f.read("secrets.lock").contains("web1"));
    assert!(!f.read("Caravel.toml").contains("data/web1.cvl"));
    f.ok("admin", &["lint", "."]);
    // Even with the old lock, the new values stay closed to it.
    f.write("secrets.lock", &old_lock);
    assert!(!f.can_read("web1", "data/smtp.cvl"));
}

#[test]
fn apply_uses_secrets_without_showing_them() {
    let f = Fixture::filled();
    let out = f.root("out").display().to_string();
    fs::write(
        f.root("repo/init.cvl"),
        format!(
            r#"
local data = require("data/web1")
local smtp = require("data/smtp")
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
  command = "curl -u me:" .. require("data/web1").password .. " https://example.org",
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
    f.rekey().ok();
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
    assert!(
        !f.root("repo/data/db1.cvl").exists(),
        "only the keys change"
    );
    fs::write(
        f.root("repo/data/db1.cvl"),
        format!("return {{ p = caravel.secret({}) }}\n", line.trim()),
    )
    .unwrap();
    assert!(
        line.starts_with('"') && line.trim().ends_with('"'),
        "{line}"
    );
    f.rekey().ok();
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

/// An edit does not decide on access, but says that something is waiting.
#[test]
fn editing_changes_no_readers() {
    let f = Fixture::filled();
    let config = f
        .read("Caravel.toml")
        .replace("[\"web1\", \"db1\"]", "[\"db1\"]");
    f.write("Caravel.toml", &config);
    f.edit_only(
        "data/smtp.cvl",
        "return { password = caravel.encrypt(\"other-hunter2\") }",
    )
    .ok()
    .says("can be read by: admin, db1, web1")
    .says("`caravel secrets rekey` takes it from: web1");
    assert!(f.can_read("web1", "data/smtp.cvl"));
    f.rekey()
        .ok()
        .says("- web1  (already: admin, db1)")
        .says("Change the passwords");
    assert!(f.can_read("db1", "data/smtp.cvl"));
    assert!(!f.can_read("web1", "data/smtp.cvl"));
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
            r#"caravel.core.File{{ path = "{out}", content = "pin=" .. require("data/web1").pin }}"#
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
    assert!(!f.read("secrets.lock").contains("data/web1.cvl"));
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

/// `evil` can change the repository, and wants to look like somebody who was confirmed.
#[test]
fn a_forged_lock_gives_nobody_access() {
    let f = Fixture::filled();
    let evil = f.new_key("evil");
    let (config, lock) = (f.read("Caravel.toml"), f.read("secrets.lock"));
    let web1 = f.new_key("web1");

    // Its own key in place of that of a host, in the lock alone.
    f.write("secrets.lock", &lock.replace(&web1, &evil));
    f.fails("admin", &["lint", "."]);
    assert!(!f.can_read("evil", "data/web1.cvl"));
    let shown = f.fails("admin", &["secrets", "rekey"]);
    assert!(shown.contains("+ web1 (new key)"), "{shown}");
    f.rekey().ok();
    assert!(!f.can_read("evil", "data/web1.cvl"));
    assert!(f.can_read("web1", "data/web1.cvl"));

    // As a global key everywhere, with lines copied from those of the admin. Only the seal tells.
    let mut forged = String::new();
    for line in lock.lines() {
        forged += &format!("{line}\n");
        if line.starts_with("admin = ") {
            let admin = f.new_key("admin");
            forged += &format!(
                "{}\n",
                line.replace("admin =", "evil =").replace(&admin, &evil)
            );
        }
    }
    let line = format!("[secrets.global]\nevil = \"{evil}\"\n");
    f.write("secrets.lock", &forged);
    f.write("Caravel.toml", &config.replace("[secrets.global]\n", &line));
    let shown = f.fails("admin", &["secrets", "rekey"]);
    assert!(
        shown.contains("evil has a global key that you have not confirmed yet"),
        "{shown}"
    );
    assert!(shown.contains("+ evil"), "{shown}");
    assert!(!f.can_read("evil", "data/web1.cvl"));
    // Nor can it apply its own change.
    let shown = f.fails("evil", &["secrets", "rekey", "--yes"]);
    assert!(shown.contains("is damaged"), "{shown}");

    // A key of its own for a file, to read what is encrypted next.
    f.write("secrets.lock", &lock);
    let start = config.find("\"data/web1.cvl\" = \"age1").unwrap();
    let key = config[start..].split('"').nth(3).unwrap();
    f.write("Caravel.toml", &config.replace(key, &evil));
    let shown = f.fails("admin", &["secrets", "decrypt", "data/web1.cvl"]);
    assert!(shown.contains("does not belong to the one"), "{shown}");
    f.fails("admin", &["lint", "."]);
    f.fails("admin", &["secrets", "rekey", "--yes"]);
}

/// The line of `file` in `[secrets.keys]`, with another public key.
fn with_file_key(config: &str, file: &str, public: &str) -> String {
    let start = config.find(&format!("\"{file}\" = \"age1")).unwrap();
    let old = config[start..].split('"').nth(3).unwrap();
    config.replace(old, public)
}

/// Only `rekey` gives access, so it does not matter who says that they were confirmed.
#[test]
fn a_new_file_is_only_for_whoever_made_it() {
    let f = Fixture::filled();
    let evil = f.new_key("evil");
    let add = |text: &str, table: &str| text.replace(table, &format!("{table}evil = \"{evil}\"\n"));
    f.write(
        "Caravel.toml",
        &add(&f.read("Caravel.toml"), "[secrets.global]\n"),
    );
    f.write("secrets.lock", &add(&f.read("secrets.lock"), "[global]\n"));
    f.write(
        "data/common.cvl",
        "return { p = caravel.encrypt(\"hunter2\") }\n",
    );
    // Somebody who has no access cannot make one at all.
    let shown = f.fails("nobody", &["secrets", "encrypt"]);
    assert!(shown.contains("no private key"), "{shown}");
    let shown = f.fails("web1", &["secrets", "encrypt"]);
    assert!(shown.contains("this takes a global key"), "{shown}");

    let shown = f.ok("admin", &["secrets", "encrypt"]);
    assert!(shown.contains("can be read by: admin\n"), "{shown}");
    for who in ["evil", "web1"] {
        assert!(!f.can_read(who, "data/common.cvl"), "{who}");
    }
    let shown = f.fails("admin", &["secrets", "rekey"]);
    assert!(
        shown.contains("evil has a global key that you have not confirmed yet"),
        "{shown}"
    );
    assert!(shown.contains("+ db1  + evil  + web1"), "{shown}");
}

/// The public key of a file decides who can read what is encrypted next.
#[test]
fn nothing_is_encrypted_for_a_key_that_somebody_put_there() {
    let f = Fixture::filled();
    let evil = f.new_key("evil");
    let plain = "return { password = caravel.encrypt(\"new-hunter2\") }\n";
    let (config, lock) = (f.read("Caravel.toml"), f.read("secrets.lock"));
    f.write(
        "Caravel.toml",
        &with_file_key(&config, "data/web1.cvl", &evil),
    );
    f.write("data/web1.cvl", plain);
    let shown = f.fails("admin", &["secrets", "encrypt"]);
    assert!(shown.contains("does not belong to the one"), "{shown}");
    assert_eq!(f.read("data/web1.cvl"), plain);

    // A whole key pair, with real lines for everybody and one for `evil`. A project of its own, with the same keys, makes it.
    let other = Fixture(Project::new(&[("init.cvl", "")]));
    for who in ["admin", "web1", "db1", "evil"] {
        let to = other.home(who).join(".config/caravel");
        fs::create_dir_all(&to).unwrap();
        fs::copy(
            f.home(who).join(".config/caravel/key.txt"),
            to.join("key.txt"),
        )
        .unwrap();
    }
    let key = |who: &str| f.new_key(who);
    let made = format!(
        "[secrets.global]\nadmin = \"{}\"\nevil = \"{evil}\"\n\n[secrets.hosts]\nweb1 = \"{}\"\ndb1 = \"{}\"\n",
        key("admin"),
        key("web1"),
        key("db1")
    );
    other.write("Caravel.toml", &made);
    let rekey = ["secrets", "rekey", "--yes"];
    other.run_as("evil", &rekey).ok();
    other.write(
        "data/web1.cvl",
        "return { password = caravel.encrypt(\"bait\") }\n",
    );
    other.run_as("evil", &["secrets", "encrypt"]).ok();
    other.run_as("evil", &rekey).ok();
    f.write("Caravel.toml", &other.read("Caravel.toml"));
    f.write("secrets.lock", &other.read("secrets.lock"));
    f.remove("data/db1.cvl");
    f.remove("data/smtp.cvl");
    let bait = other.read("data/web1.cvl");
    f.write("data/web1.cvl", &bait);
    // All of it fits together, so it takes no key to see nothing wrong.
    f.ok("nobody", &["lint", "."]);
    f.write("data/web1.cvl", plain);
    for args in [
        &["secrets", "encrypt"][..],
        &[
            "secrets",
            "encrypt",
            "--to",
            "data/web1.cvl",
            "--string",
            "x",
        ],
    ] {
        let shown = f.fails("admin", args);
        assert!(
            shown.contains("you have not confirmed the key of data/web1.cvl"),
            "{shown}"
        );
    }
    assert_eq!(f.read("data/web1.cvl"), plain);
    let run = f.edit_only(
        "data/web1.cvl",
        "return { password = caravel.encrypt(\"other-hunter2\") }",
    );
    run.fails_with("you have not confirmed the key of data/web1.cvl");
    f.write("data/web1.cvl", &bait);
    let shown = f.fails("admin", &["secrets", "rekey"]);
    assert!(
        shown.contains("evil has a global key that you have not confirmed yet"),
        "{shown}"
    );
    assert!(
        shown.contains("has a key that somebody else made. It can be read by: admin, evil, web1"),
        "{shown}"
    );

    f.write("Caravel.toml", &config);
    f.write("secrets.lock", &lock);
}

/// The second person confirms once what the first one made, and then works with it.
#[test]
fn a_key_that_somebody_else_made_is_confirmed_once() {
    let f = Fixture::filled();
    let grace = f.new_key("grace");
    f.run(&["secrets", "global", "add", "grace", &grace]).ok();
    f.rekey().ok();
    let plain = "return { password = caravel.encrypt(\"new-hunter2\") }\n";
    f.write("data/smtp.cvl", plain);
    let shown = f.fails("grace", &["secrets", "encrypt"]);
    assert!(
        shown.contains("you have not confirmed the key of data/smtp.cvl"),
        "{shown}"
    );
    let rekey = ["secrets", "rekey", "--yes"];
    f.run_as("grace", &rekey)
        .ok()
        .says("can be read by: admin, db1, grace, web1");
    f.run_as("grace", &["secrets", "encrypt"]).ok();
    f.run_as("grace", &rekey)
        .ok()
        .says("everything is applied already");
    // And what the first one confirmed still counts.
    f.write("data/smtp.cvl", plain);
    f.ok("admin", &["secrets", "encrypt"]);
    f.rekey().ok().says("everything is applied already");
    assert!(f.can_read("web1", "data/smtp.cvl"));
    f.ok("admin", &["lint", "."]);
}

#[test]
fn a_secret_copied_to_another_hosts_file_is_refused() {
    let f = Fixture::filled();
    fs::copy(f.root("repo/data/db1.cvl"), f.root("repo/data/web1.cvl")).unwrap();
    f.fails("admin", &["lint", "."]);
    let before = f.read("data/web1.cvl");
    let message = f.fails("admin", &["secrets", "decrypt", "data/web1.cvl"]);
    assert!(
        message.contains("encrypted for \"data/db1.cvl\""),
        "{message}"
    );
    // Nor does a new key for the file change what it says.
    let config = f.read("Caravel.toml");
    let config: String = (config.lines())
        .filter(|l| !l.starts_with("web1 ="))
        .map(|l| l.replace("[\"web1\", ", "[") + "\n")
        .collect();
    f.write("Caravel.toml", &config);
    f.fails("admin", &["secrets", "rekey", "--yes"]);
    assert_eq!(f.read("data/web1.cvl"), before, "nothing was written");
    assert!(!f.can_read("web1", "data/web1.cvl"));
}

#[test]
fn a_lost_lock_is_explained() {
    let f = Fixture::filled();
    let lock = f.read("secrets.lock");
    f.remove("secrets.lock");
    f.fails("admin", &["lint", "."]);
    let shown = f.fails("admin", &["secrets", "rekey", "--yes"]);
    assert!(shown.contains("data/db1.cvl"), "{shown}");
    // Nothing is encrypted for a key that nobody has.
    let plain = "return { password = caravel.encrypt(\"new-hunter2\") }\n";
    let before = f.read("data/web1.cvl");
    f.write("data/web1.cvl", plain);
    let shown = f.fails("admin", &["secrets", "encrypt"]);
    assert!(shown.contains("get it back from git"), "{shown}");
    assert_eq!(f.read("data/web1.cvl"), plain);
    f.write("data/web1.cvl", &before);
    // Nothing makes it look fine again, as the keys are gone.
    f.fails("admin", &["lint", "."]);
    f.write("secrets.lock", &lock);
    f.ok("admin", &["lint", "."]);
}

/// Git can merge a new value with a change of readers without a conflict.
#[test]
fn a_value_merged_in_with_the_old_key_is_noticed() {
    let f = Fixture::filled();
    let old = f.read("data/smtp.cvl");
    let config = f
        .read("Caravel.toml")
        .replace("[\"web1\", \"db1\"]", "[\"db1\"]");
    f.write("Caravel.toml", &config);
    f.rekey().ok();
    f.ok("admin", &["lint", "."]);
    f.write("data/smtp.cvl", &old);
    for args in [&["lint", "."][..], &["secrets", "decrypt", "data/smtp.cvl"]] {
        let shown = f.fails("admin", args);
        assert!(shown.contains("data/smtp.cvl"), "{shown}");
        assert!(
            shown.contains("a key that the file no longer has"),
            "{shown}"
        );
    }
}

/// Two people each add a file, and keep the lines of both sides.
#[test]
fn both_sides_of_a_merge_can_be_kept() {
    let f = Fixture::filled();
    let code = |v: &str| format!("return {{ p = caravel.encrypt(\"{v}-hunter2\") }}");
    let before = (f.read("Caravel.toml"), f.read("secrets.lock"));
    f.edit("data/a.cvl", &code("a")).ok();
    let one = (f.read("Caravel.toml"), f.read("secrets.lock"));
    f.write("Caravel.toml", &before.0);
    f.write("secrets.lock", &before.1);
    // As in the branch of the other person, which does not have it.
    let first = f.read("data/a.cvl");
    f.remove("data/a.cvl");
    f.edit("data/b.cvl", &code("b")).ok();
    // What the second side has and the first one does not.
    let merge = |ours: &str, theirs: &str, base: &str| {
        let new = theirs.lines().filter(|l| !base.lines().any(|b| b == *l));
        format!("{ours}{}\n", new.collect::<Vec<_>>().join("\n"))
    };
    let config = merge(&one.0, &f.read("Caravel.toml"), &before.0);
    let lock = f.read("secrets.lock");
    let table = &lock[lock.find("[files.\"data/b.cvl\"]").unwrap()..];
    let table = table.split("\n\n").next().unwrap();
    // The last table in the file may be another one than [secrets.keys].
    let line = config.lines().last().unwrap().to_string();
    let config = one
        .0
        .replace("[secrets.keys]\n", &format!("[secrets.keys]\n{line}\n"));
    f.write("Caravel.toml", &config);
    f.write("secrets.lock", &format!("{}\n{table}\n", one.1));
    f.write("data/a.cvl", &first);
    f.ok("admin", &["lint", "."]);
    f.rekey().ok().says("everything is applied already");
    assert!(f.can_read("admin", "data/a.cvl") && f.can_read("admin", "data/b.cvl"));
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
    let kept = kept.split('"').nth(1).unwrap();
    let web1 = format!(
        "return {{ password = caravel.secret(\"{kept}\"), -- mine\n  a = caravel.encrypt(\"one-hunter2\"), b = caravel.encrypt \"two-hunter2\" }}\n"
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
        out.contains("2 values encrypted, can be read by: admin, web1"),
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
    f.rekey().ok();
    assert!(f.can_read("web1", "data/web1.cvl"));
}

/// No list names the file, so only the global keys can read it.
#[test]
fn a_file_that_no_list_names_is_for_the_global_keys() {
    let f = Fixture::new();
    f.edit("roles/x.cvl", "return caravel.encrypt(\"hunter2\")")
        .ok()
        .says("can be read by: admin\n");
    assert!(f.can_read("admin", "roles/x.cvl"));
    assert!(!f.can_read("web1", "roles/x.cvl"));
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
    let code = format!("return {{ p = caravel.secret({}) }}\n", value.trim());
    fs::create_dir_all(f.root("repo/data")).unwrap();
    fs::write(f.root("repo/data/web1.cvl"), code).unwrap();
    f.rekey().ok();
    let plain = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert!(plain.contains("caravel.encrypt(\"a+b/c=\")"), "{plain}");
}
