//! The life of a project with secrets, driven through the real command line.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use tempfile::TempDir;

struct Fixture(TempDir);

impl Fixture {
    /// An admin, two hosts with their own data files, and one shared file.
    fn new() -> Self {
        let f = Self(TempDir::new().unwrap());
        fs::create_dir(f.path("repo")).unwrap();
        fs::write(f.path("repo/init.cvl"), "").unwrap();
        f.ok("lucas", &["secrets", "init", "--name", "lucas"]);
        for host in ["web1", "db1"] {
            f.add_host(host);
        }
        f.config_add("[secrets.shared]\n\"data/smtp.cvl\" = [\"web1\", \"db1\"]\n");
        f
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn key(&self, who: &str) -> String {
        self.path(&format!("{who}.key")).display().to_string()
    }

    fn config_add(&self, text: &str) {
        let path = self.path("repo/Caravel.toml");
        let old = fs::read_to_string(&path).unwrap_or_default();
        fs::write(path, format!("{old}\n{text}")).unwrap();
    }

    fn add_host(&self, host: &str) {
        let out = self.ok(host, &["secrets", "keygen"]);
        let public = out.split_whitespace().last().unwrap().to_string();
        let path = self.path("repo/Caravel.toml");
        let mut text = fs::read_to_string(&path).unwrap();
        if !text.contains("[secrets.hosts]") {
            text += "\n[secrets.hosts]\n";
        }
        text = text.replace(
            "[secrets.hosts]\n",
            &format!("[secrets.hosts]\n{host} = \"{public}\"\n"),
        );
        fs::write(path, text).unwrap();
    }

    fn run(&self, who: &str, args: &[&str]) -> Output {
        self.command(who, args).output().unwrap()
    }

    fn command(&self, who: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_caravel"));
        command
            .args(args)
            .current_dir(self.path("repo"))
            .env("HOME", self.0.path())
            .env("CARAVEL_KEY_FILE", self.key(who))
            // Through sh, as a script just written can be "busy" while other tests start programs.
            .env("EDITOR", format!("sh {}", self.path("editor.sh").display()))
            .env_remove("VISUAL")
            .env_remove("CARAVEL_FACTS_DIR")
            .stdin(std::process::Stdio::null());
        command
    }

    fn ok(&self, who: &str, args: &[&str]) -> String {
        let out = self.run(who, args);
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn fails(&self, who: &str, args: &[&str]) -> String {
        let out = self.run(who, args);
        assert!(!out.status.success(), "{args:?} should fail");
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }

    /// `secrets edit`, with an "editor" that writes `contents`.
    fn edit(&self, file: &str, contents: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = self.path("editor.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ncat > \"$1\" <<'END'\n{contents}\nEND\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        self.ok("lucas", &["secrets", "edit", file, "--yes"]);
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path("repo").join(name)).unwrap()
    }

    fn filled() -> Self {
        let f = Self::new();
        f.edit(
            "data/web1.cvl",
            "return { password = caravel.encrypt(\"web-hunter2\") }",
        );
        f.edit(
            "data/db1.cvl",
            "return { password = caravel.encrypt(\"db-hunter2\") }",
        );
        f.edit(
            "data/smtp.cvl",
            "return { password = caravel.encrypt(\"smtp-hunter2\") }",
        );
        f
    }

    fn can_read(&self, who: &str, file: &str) -> bool {
        let out = self.run(who, &["secrets", "decrypt", file]);
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("hunter2")
    }
}

#[test]
fn each_host_reads_only_its_own_and_shared_files() {
    let f = Fixture::filled();
    assert!(!f.read("data/web1.cvl").contains("web-hunter2"));
    assert!(f.read("data/web1.cvl").contains("caravel.secret("));
    for (who, file, allowed) in [
        ("lucas", "data/db1.cvl", true),
        ("web1", "data/web1.cvl", true),
        ("web1", "data/smtp.cvl", true),
        ("web1", "data/db1.cvl", false),
        ("db1", "data/web1.cvl", false),
    ] {
        assert_eq!(f.can_read(who, file), allowed, "{who} {file}");
    }
    f.ok("lucas", &["validate", "."]);
}

#[test]
fn editing_leaves_unchanged_values_alone() {
    let f = Fixture::new();
    f.edit(
        "data/web1.cvl",
        "return { a = caravel.encrypt(\"first-hunter2\"), b = caravel.encrypt(\"second\") }",
    );
    let before = f.read("data/web1.cvl");
    f.edit(
        "data/web1.cvl",
        "return { a = caravel.encrypt(\"first-hunter2\"), b = caravel.encrypt(\"changed\") }",
    );
    let after = f.read("data/web1.cvl");
    let first = |s: &str| s.split('"').nth(1).unwrap().to_string();
    assert_eq!(first(&before), first(&after));
    assert_ne!(before, after);
}

#[test]
fn changing_readers_encrypts_the_values_again() {
    let f = Fixture::filled();
    let value = f.read("data/smtp.cvl");

    f.add_host("web2");
    let config = f
        .read("Caravel.toml")
        .replace("[\"web1\", \"db1\"]", "[\"web1\", \"db1\", \"web2\"]");
    fs::write(f.path("repo/Caravel.toml"), &config).unwrap();
    assert!(f.fails("lucas", &["validate", "."]).contains("out of date"));
    // Granting access needs confirmation.
    assert!(f.fails("lucas", &["secrets", "sync"]).contains("--yes"));
    assert!(!f.can_read("web2", "data/smtp.cvl"));
    f.ok("lucas", &["secrets", "sync", "--yes"]);
    assert!(f.can_read("web2", "data/smtp.cvl"));
    assert_ne!(f.read("data/smtp.cvl"), value);
    assert!(f.can_read("web1", "data/smtp.cvl"));

    // web1 is compromised: it keeps a copy of everything it could read.
    let old_lock = f.read("secrets.lock");
    let value = f.read("data/smtp.cvl");
    let config: String = config
        .lines()
        .filter(|l| !l.starts_with("web1 ="))
        .map(|l| l.replace("[\"web1\", ", "[") + "\n")
        .collect();
    fs::write(f.path("repo/Caravel.toml"), config).unwrap();
    fs::remove_file(f.path("repo/data/web1.cvl")).unwrap();
    f.ok("lucas", &["secrets", "sync", "--yes"]);
    assert_ne!(f.read("data/smtp.cvl"), value, "encrypted again");
    assert!(f.can_read("db1", "data/smtp.cvl"));
    assert!(!f.can_read("web1", "data/smtp.cvl"));
    assert!(!f.read("secrets.lock").contains("web1"));
    // Even with the old lock, the new values stay closed to it.
    fs::write(f.path("repo/secrets.lock"), old_lock).unwrap();
    assert!(!f.can_read("web1", "data/smtp.cvl"));
}

#[test]
fn apply_uses_secrets_without_showing_them() {
    let f = Fixture::filled();
    let out = f.path("out").display().to_string();
    fs::write(
        f.path("repo/init.cvl"),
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
    let report = f.path("report.json").display().to_string();
    let result = f.run("web1", &["apply", ".", "--diff", "--report", &report]);
    let shown = String::from_utf8_lossy(&result.stdout).into_owned()
        + &String::from_utf8_lossy(&result.stderr);
    let report = fs::read_to_string(report).unwrap();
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
    assert_eq!(
        mode & 0o777,
        0o600,
        "a new file holding a secret is private"
    );

    // Another host cannot run web1's data.
    let denied = f.fails("db1", &["apply", ".", "--check"]);
    assert!(denied.contains("cannot open data/web1.cvl"), "{denied}");
}

/// `systemctl show` tells every user what a timer runs.
#[test]
fn a_timer_refuses_a_secret() {
    let f = Fixture::filled();
    fs::write(
        f.path("repo/init.cvl"),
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
        f.path("tls.key"),
        "-----BEGIN KEY-----\nhunter2hunter2\n-----END KEY-----\n",
    )
    .unwrap();
    let source = f.path("tls.key").display().to_string();
    let destination = "data/web1/tls.key.age";
    f.ok(
        "lucas",
        &[
            "secrets",
            "encrypt",
            "--for",
            destination,
            "--file",
            &source,
            "--yes",
        ],
    );
    assert!(f.can_read("web1", destination));
    assert!(!f.can_read("db1", destination));

    let line = f.ok(
        "lucas",
        &[
            "secrets",
            "encrypt",
            "--for",
            "data/db1.cvl",
            "--string",
            "pasted-hunter2",
            "--yes",
        ],
    );
    assert!(
        !f.path("repo/data/db1.cvl").exists(),
        "nothing but the lock changes"
    );
    fs::write(
        f.path("repo/data/db1.cvl"),
        format!("return {{ p = caravel.secret({}) }}\n", line.trim()),
    )
    .unwrap();
    assert!(
        line.starts_with('"') && line.trim().ends_with('"'),
        "{line}"
    );
    assert!(f.can_read("db1", "data/db1.cvl"));
    f.ok("lucas", &["validate", "."]);

    let out = f.path("copied").display().to_string();
    fs::write(
        f.path("repo/init.cvl"),
        format!(r#"caravel.core.File{{ path = "{out}", source = "{destination}" }}"#),
    )
    .unwrap();
    let shown = f.ok("web1", &["apply", ".", "--diff"]);
    assert!(!shown.contains("hunter2"), "{shown}");
    assert_eq!(
        fs::read(&out).unwrap(),
        fs::read(f.path("tls.key")).unwrap()
    );
}

#[test]
fn editing_after_a_reader_is_removed_leaves_nothing_under_the_old_key() {
    let f = Fixture::filled();
    let config = f
        .read("Caravel.toml")
        .replace("[\"web1\", \"db1\"]", "[\"db1\"]");
    fs::write(f.path("repo/Caravel.toml"), config).unwrap();
    f.edit(
        "data/smtp.cvl",
        "return { password = caravel.encrypt(\"smtp-hunter2\") }",
    );
    assert!(f.can_read("db1", "data/smtp.cvl"));
    assert!(!f.can_read("web1", "data/smtp.cvl"));
}

#[test]
fn a_short_secret_still_makes_a_file_sensitive() {
    let f = Fixture::new();
    f.edit("data/web1.cvl", "return { pin = caravel.encrypt(\"7q\") }");
    let out = f.path("pin").display().to_string();
    fs::write(
        f.path("repo/init.cvl"),
        format!(
            r#"caravel.core.File{{ path = "{out}", content = "pin=" .. require("data/web1").pin }}"#
        ),
    )
    .unwrap();
    let shown = f.ok("web1", &["apply", ".", "--diff"]);
    assert!(!shown.contains("7q"), "{shown}");
}

/// An editor that does not wait must not get the untouched template saved for it.
#[test]
fn nothing_is_saved_when_the_editor_returns_without_changes() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let script = f.path("editor.sh");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let out = f.run("lucas", &["secrets", "edit", "data/web1.cvl", "--yes"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("was not written"));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--wait"));
    assert!(!f.path("repo/data/web1.cvl").exists());
    assert!(!f.path("repo/secrets.lock").exists());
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
    );
    let opened = f.path("opened");
    // An editor that stays open for as long as it has something to edit.
    let script = format!(
        "echo \"$1\" >'{0}.new'; mv '{0}.new' '{0}'\nwhile [ -e \"$1\" ]; do sleep 0.05; done\n",
        opened.display()
    );
    fs::write(f.path("editor.sh"), script).unwrap();
    for signal in [Signal::SIGHUP, Signal::SIGTERM] {
        let _ = fs::remove_file(&opened);
        let mut child = f
            .command("lucas", &["secrets", "edit", "data/web1.cvl", "--yes"])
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

/// The key in the first of `Caravel.toml`'s lines that starts with `name =`.
fn swap_key(text: &str, name: &str, key: &str) -> String {
    text.lines()
        .map(|l| match l.starts_with(&format!("{name} =")) {
            true => format!("{name} = \"{key}\"\n"),
            false => format!("{l}\n"),
        })
        .collect()
}

#[test]
fn a_forged_lock_gives_nobody_access() {
    let f = Fixture::filled();
    let evil = f.ok("evil", &["secrets", "keygen"]);
    let evil = evil.split_whitespace().last().unwrap();
    // Every key in the lock is the attacker's.
    let lock = ["lucas", "web1", "db1"]
        .iter()
        .fold(f.read("secrets.lock"), |lock, who| {
            swap_key(&lock, who, evil)
        });
    fs::write(f.path("repo/secrets.lock"), lock).unwrap();
    f.fails("lucas", &["validate", "."]);
    f.edit(
        "data/web1.cvl",
        "return { password = caravel.encrypt(\"new-hunter2\") }",
    );
    assert!(f.can_read("web1", "data/web1.cvl"));
    assert!(!f.can_read("evil", "data/web1.cvl"));
}

/// Someone who adds themselves to both `Caravel.toml` and the lock is not "new", but the
/// admin must still see them before anything is encrypted for them.
#[test]
fn every_reader_is_listed_when_access_changes() {
    let f = Fixture::filled();
    f.add_host("evil");
    f.add_host("web2");
    let evil: String = f
        .read("Caravel.toml")
        .lines()
        .find(|l| l.starts_with("evil ="))
        .unwrap()
        .into();
    let config = f.read("Caravel.toml").replace(
        "[\"web1\", \"db1\"]",
        "[\"web1\", \"db1\", \"evil\", \"web2\"]",
    );
    fs::write(f.path("repo/Caravel.toml"), config).unwrap();
    let lock = f.read("secrets.lock").replace(
        "[\"data/smtp.cvl\"]\n",
        &format!("[\"data/smtp.cvl\"]\n{evil}\n"),
    );
    fs::write(f.path("repo/secrets.lock"), lock).unwrap();
    let shown = f.fails("lucas", &["secrets", "sync"]);
    assert!(
        shown.contains("+ web2  (already: db1, evil, lucas, web1)"),
        "{shown}"
    );
    assert!(!f.can_read("evil", "data/smtp.cvl"));
}

#[test]
fn a_secret_copied_to_another_hosts_file_is_refused() {
    let f = Fixture::filled();
    fs::copy(f.path("repo/data/db1.cvl"), f.path("repo/data/web1.cvl")).unwrap();
    // Make it look as if web1's file needs encrypting again.
    fs::remove_file(f.path("repo/secrets.lock")).unwrap();
    let before = f.read("data/web1.cvl");
    let message = f.fails("lucas", &["secrets", "sync", "--yes"]);
    assert!(
        message.contains("encrypted for \"data/db1.cvl\""),
        "{message}"
    );
    f.fails("lucas", &["secrets", "decrypt", "data/web1.cvl"]);
    assert_eq!(f.read("data/web1.cvl"), before, "nothing was written");
    assert!(!f.can_read("web1", "data/web1.cvl"));
}

#[test]
fn a_lost_lock_is_made_again() {
    let f = Fixture::filled();
    let lock = f.read("secrets.lock");
    fs::remove_file(f.path("repo/secrets.lock")).unwrap();
    f.fails("lucas", &["validate", "."]);
    f.ok("lucas", &["secrets", "sync", "--yes"]);
    assert_eq!(f.read("secrets.lock"), lock);
    f.ok("lucas", &["validate", "."]);
    assert!(f.can_read("db1", "data/smtp.cvl"));
}

/// Git can merge a new value with a change of readers without a conflict.
#[test]
fn a_value_merged_in_with_the_old_readers_is_noticed() {
    let f = Fixture::filled();
    let old = f.read("data/smtp.cvl");
    let config = f
        .read("Caravel.toml")
        .replace("[\"web1\", \"db1\"]", "[\"db1\"]");
    fs::write(f.path("repo/Caravel.toml"), config).unwrap();
    f.ok("lucas", &["secrets", "sync", "--yes"]);
    f.ok("lucas", &["validate", "."]);
    fs::write(f.path("repo/data/smtp.cvl"), old).unwrap();
    assert!(f.can_read("web1", "data/smtp.cvl"));
    assert!(f.fails("lucas", &["validate", "."]).contains("out of date"));
    f.ok("lucas", &["secrets", "sync"]);
    assert!(!f.can_read("web1", "data/smtp.cvl"));
    assert!(f.can_read("db1", "data/smtp.cvl"));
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
    );
    let saved = f.read("data/web1.cvl");
    assert!(!saved.contains("hunter2"), "{saved}");
    assert_eq!(saved.matches("caravel.secret(").count(), 3);
    let shown = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert_eq!(shown.matches("hunter2").count(), 3, "{shown}");

    // What cannot be encrypted is not saved, and does not pass validation.
    let odd = "local e = caravel.encrypt\nreturn { p = e(\"hunter2\") }\n";
    fs::write(
        f.path("editor.sh"),
        format!("#!/bin/sh\ncat > \"$1\" <<'END'\n{odd}END\n"),
    )
    .unwrap();
    let message = f.fails("lucas", &["secrets", "edit", "data/web1.cvl", "--yes"]);
    assert!(
        message.contains("was not saved") && message.contains("line 1"),
        "{message}"
    );
    assert_eq!(f.read("data/web1.cvl"), saved);
    fs::write(f.path("repo/data/web1.cvl"), odd).unwrap();
    f.fails("lucas", &["validate", "."]);
}

#[test]
fn encrypt_does_every_waiting_value_or_none() {
    let f = Fixture::filled();
    let nothing = f.ok("lucas", &["secrets", "encrypt"]);
    assert!(nothing.contains("nothing is waiting"), "{nothing}");
    let write = |name: &str, text: &str| fs::write(f.path("repo").join(name), text).unwrap();
    let kept = f.read("data/web1.cvl");
    let kept = kept.split('"').nth(1).unwrap();
    let web1 = format!(
        "return {{ password = caravel.secret(\"{kept}\"), -- mine\n  a = caravel.encrypt(\"one-hunter2\"), b = caravel.encrypt \"two-hunter2\" }}\n"
    );
    write("data/web1.cvl", &web1);
    let smtp = "return { password = caravel.encrypt(\"new-hunter2\") }\n";
    write("data/smtp.cvl", smtp);

    // One file that nobody may read, or that cannot be understood, stops all of it.
    for bad in ["return caravel.encrypt(\"x\")", "return caravel.encrypt(x)"] {
        write("other.cvl", bad);
        assert!(
            f.fails("lucas", &["secrets", "encrypt", "--yes"])
                .contains("other.cvl")
        );
        assert_eq!(f.read("data/web1.cvl"), web1);
        assert_eq!(f.read("data/smtp.cvl"), smtp);
    }

    // Naming a file leaves the others alone, and needs no private key or --yes, as its
    // readers have not changed.
    let out = f.ok("nobody", &["secrets", "encrypt", "data/web1.cvl"]);
    assert!(
        out.contains("2 values encrypted, can be read by: lucas, web1"),
        "{out}"
    );
    let saved = f.read("data/web1.cvl");
    assert!(saved.contains(kept) && saved.contains("-- mine"), "{saved}");
    assert!(!saved.contains("hunter2"), "{saved}");
    let shown = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert_eq!(shown.matches("hunter2").count(), 3, "{shown}");
    assert_eq!(f.read("data/smtp.cvl"), smtp);

    fs::remove_file(f.path("repo/other.cvl")).unwrap();
    f.ok("lucas", &["secrets", "encrypt"]);
    assert!(f.can_read("db1", "data/smtp.cvl"));
    f.ok("lucas", &["validate", "."]);
}

#[test]
fn encrypt_asks_before_giving_a_new_file_readers() {
    let f = Fixture::new();
    fs::create_dir(f.path("repo/data")).unwrap();
    let plain = "return { p = caravel.encrypt(\"hunter2\") }\n";
    fs::write(f.path("repo/data/web1.cvl"), plain).unwrap();
    let asked = f.fails("lucas", &["secrets", "encrypt"]);
    assert!(asked.contains("+ lucas  + web1"), "{asked}");
    assert_eq!(f.read("data/web1.cvl"), plain);
    f.ok("lucas", &["secrets", "encrypt", "--yes"]);
    assert!(f.can_read("web1", "data/web1.cvl"));
}

/// Saving without a change must be enough to encrypt what was waiting.
#[test]
fn editing_encrypts_values_that_were_waiting() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    fs::create_dir(f.path("repo/data")).unwrap();
    fs::write(
        f.path("repo/data/web1.cvl"),
        "return { p = caravel.encrypt(\"hunter2\") }\n",
    )
    .unwrap();
    let script = f.path("editor.sh");
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    f.ok("lucas", &["secrets", "edit", "data/web1.cvl", "--yes"]);
    assert!(!f.read("data/web1.cvl").contains("hunter2"));
    assert!(f.can_read("web1", "data/web1.cvl"));
}

#[test]
fn a_lock_from_the_first_design_is_explained() {
    let f = Fixture::new();
    fs::write(
        f.path("repo/secrets.lock"),
        "[\"data/web1.cvl\"]\npublic = \"age1x\"\nprivate = \"x\"\n[\"data/web1.cvl\".readers]\nlucas = \"age1y\"\n",
    )
    .unwrap();
    let message = f.fails("lucas", &["secrets", "sync"]);
    assert!(message.contains("older Caravel"), "{message}");
}

#[test]
fn mistakes_are_explained() {
    let f = Fixture::new();
    let message = f.fails(
        "lucas",
        &[
            "secrets",
            "encrypt",
            "--for",
            "roles/x.cvl",
            "--string",
            "v",
        ],
    );
    assert!(message.contains("nothing says who can read"), "{message}");

    fs::write(
        f.path("repo/init.cvl"),
        "local x = caravel.encrypt(\"oops\")",
    )
    .unwrap();
    let message = f.fails("lucas", &["apply", "."]);
    assert!(message.contains("not encrypted yet"), "{message}");
    let message = f.fails("lucas", &["validate", "."]);
    assert!(message.contains("not encrypted yet"), "{message}");
}

/// As in the guide: a program supplies the value, and there is no private key.
#[test]
fn a_script_can_pipe_in_a_value() {
    let f = Fixture::new();
    let mut command = f.command(
        "nobody",
        &["secrets", "encrypt", "--for", "data/web1.cvl", "--yes"],
    );
    fs::write(f.path("value"), "a+b/c=\n").unwrap();
    command.stdin(fs::File::open(f.path("value")).unwrap());
    let out = command.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let value = String::from_utf8(out.stdout).unwrap();
    let code = format!("return {{ p = caravel.secret({}) }}\n", value.trim());
    fs::create_dir_all(f.path("repo/data")).unwrap();
    fs::write(f.path("repo/data/web1.cvl"), code).unwrap();
    let plain = f.ok("web1", &["secrets", "decrypt", "data/web1.cvl"]);
    assert!(plain.contains("caravel.encrypt(\"a+b/c=\")"), "{plain}");
}
