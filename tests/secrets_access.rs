//! `caravel secrets key`, `admin`, `host`, `share`, `rekey` and `status`: who gets access, and who does not.

mod common;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::Stdio;

use common::{Project, Run};

const PLAIN: &str = "s3cret-value";

/// One admin and two hosts, each with a secret, and a file for all that are called `web*`.
fn fleet() -> Project {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", "")]);
    p.secrets(&["web1", "db1"], "\"data/smtp.cvl\" = [\"web*\"] # all");
    for file in ["web1", "db1", "smtp"] {
        let code = format!("return {{ p = caravel.encrypt(\"{file}-{PLAIN}\") }}");
        p.edit(&format!("data/{file}.cvl"), &code).ok();
    }
    p
}

fn can_read(p: &Project, who: &str, file: &str) -> bool {
    let run = p.run_as(who, &["secrets", "decrypt", file]);
    assert_eq!(run.success, run.output.contains(PLAIN), "{}", run.output);
    run.success
}

/// Everything that a command could have changed.
fn state(p: &Project) -> Vec<String> {
    let files = [
        "secrets.toml",
        "data/web1.cvl",
        "data/db1.cvl",
        "data/smtp.cvl",
    ];
    files
        .map(|f| fs::read_to_string(p.root("repo").join(f)).unwrap_or_default())
        .to_vec()
}

fn with_input(p: &Project, args: &[&str], input: &str) -> Run {
    let mut child = p
        .command_as("admin", args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The command may refuse before it reads anything.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    p.finished(child.wait_with_output().unwrap())
}

/// With somebody at the terminal, who types this.
fn at_terminal(p: &Project, who: &str, args: &[&str], typed: &str) -> Run {
    let pty = nix::pty::openpty(None, None).unwrap();
    fs::File::from(pty.master.try_clone().unwrap())
        .write_all(typed.as_bytes())
        .unwrap();
    let mut command = p.command_as(who, args);
    p.finished(command.stdin(Stdio::from(pty.slave)).output().unwrap())
}

#[test]
fn nobody_gets_access_without_a_yes() {
    let p = fleet();
    let (web2, mary) = (p.new_key("web2"), p.new_key("mary"));
    let before = state(&p);
    let host = ["secrets", "host", "add", "web2", &web2];
    let admin = ["secrets", "admin", "add", "mary", &mary];
    for args in [&host, &admin] {
        // Without anyone to ask, and after a no, nothing changes.
        p.run(args).fails_with("--yes");
        for answer in ["n\n", "\n", "yep\n"] {
            at_terminal(&p, "admin", args, answer).fails_with("nothing changed");
        }
    }
    assert_eq!(state(&p), before);

    at_terminal(&p, "admin", &host, "y\n")
        .ok()
        .says("data/smtp.cvl                  + web2  (already: web1)")
        .says("added web2 to [hosts] in secrets.toml");
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
    assert!(!can_read(&p, "web2", "data/web1.cvl"));
    let after = state(&p);
    assert_eq!(
        after[1..3],
        before[1..3],
        "only what web2 can read is changed"
    );

    let run = at_terminal(&p, "admin", &admin, "y\n");
    run.ok().says("added mary to [admins] in secrets.toml");
    for file in ["data/web1.cvl", "data/db1.cvl", "data/smtp.cvl"] {
        run.says(&format!("{file:<30} + mary"));
        assert!(can_read(&p, "mary", file));
    }
    assert!(can_read(&p, "web1", "data/smtp.cvl"));
    p.run(&["lint", "."]).ok();

    // The comments, and all that was written by hand, are still there.
    let config = p.read("secrets.toml");
    assert!(
        config.starts_with("# Safe to commit: this file holds no secrets"),
        "{config}"
    );
    assert!(config.contains("[\"web*\"] # all\n"), "{config}");
    assert_eq!(p.read("Caravel.toml"), "");

    // Once more is no change.
    let before = state(&p);
    p.run(&host).ok().says("already");
    p.rekey().ok().says("already");
    assert_eq!(state(&p), before);
}

/// In a new project, nobody can read anything yet, so the first admin needs nobody else.
#[test]
fn the_first_admin_makes_the_list() {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", "")]);
    let (blackbeard, calico) = (p.new_key("blackbeard"), p.new_key("calico"));
    p.run_as("blackbeard", &["secrets", "rekey"])
        .fails_with("no admin in secrets.toml yet");
    p.write(
        "data/web1.cvl",
        "return caravel.encrypt(\"s3cret-value\")\n",
    );
    p.run_as("blackbeard", &["secrets", "encrypt"])
        .fails_with("no admin in secrets.toml yet");
    for args in [
        &["host", "add", "web1", &calico][..],
        &["share", "data/x.cvl", "web1"],
    ] {
        p.run_as("blackbeard", &[&["secrets"], args].concat())
            .fails_with("no admin in secrets.toml yet, who has to come first");
    }
    assert!(!p.root("repo/secrets.toml").exists());

    let add = ["secrets", "admin", "add", "blackbeard", &blackbeard];
    let shown = p.command_as("blackbeard", &add).output().unwrap();
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert!(
        shown.contains("created secrets.toml, the list of who can read the secrets: it holds only public keys, and is safe to commit"),
        "{shown}"
    );
    assert!(
        shown.contains("added blackbeard to [admins] in secrets.toml"),
        "{shown}"
    );
    let text = p.read("secrets.toml");
    assert!(
        text.starts_with("# Safe to commit: this file holds no secrets, only public keys.\n"),
        "{text}"
    );
    p.run_as("blackbeard", &["secrets", "encrypt"]).ok();

    // Nobody lets themself in, however they try.
    let before = (p.read("secrets.toml"), p.read("data/web1.cvl"));
    let add = ["secrets", "admin", "add", "calico", &calico, "--yes"];
    p.run_as("calico", &add)
        .fails_with("your key cannot open data/web1.cvl, which is for: admins only");
    p.run_as("nobody", &add).fails_with("no private key");
    assert_eq!((p.read("secrets.toml"), p.read("data/web1.cvl")), before);
    p.write(
        "secrets.toml",
        &format!(
            "{}\n",
            before
                .0
                .replace("[admins]\n", &format!("[admins]\ncalico = \"{calico}\"\n"))
        ),
    );
    p.run_as("calico", &["secrets", "rekey", "--yes"]).fails_with(
        "your key cannot open data/web1.cvl yet: it is in secrets.toml, but the file was not encrypted for it",
    );
    p.write("secrets.toml", &before.0);
    let run = p.run_as("blackbeard", &add);
    run.ok().says("+ calico (admin)\n");
    assert!(!run.output.contains("created"), "{}", run.output);
    assert!(can_read(&p, "calico", "data/web1.cvl"));
}

#[test]
fn files_are_shared_with_hosts_patterns_and_tags() {
    let p = fleet();
    p.add_host("web2").ok();
    p.add_host("mail1").ok();
    p.write(
        "Caravel.toml",
        "[tags]\nedge = [\"web*\", \"mail1\"]\nnobody = []\n",
    );
    let file = "data/api.cvl";
    let before = state(&p);
    p.run(&["secrets", "share", file, "db1", "@egde"])
        .fails_with("there is no tag \"egde\" in [tags] in Caravel.toml");
    p.run(&["secrets", "share", file, "edge"])
        .fails_with("no host is called edge, but a tag is: write '@edge'");
    assert_eq!(state(&p), before);

    // Nothing is encrypted yet, so there is nothing to ask.
    p.run(&["secrets", "share", file, "db1", "@edge", "@nobody"])
        .ok()
        .says("shared data/api.cvl with db1, @edge, @nobody")
        .says("warning: no host has a key for \"@nobody\" yet");
    p.run(&["secrets", "share", file, "db1"])
        .ok()
        .says("already");
    p.edit(file, &format!("return caravel.encrypt(\"{PLAIN}\")"))
        .ok()
        .says("can be read by: db1, mail1, web1, web2\n");
    for who in ["db1", "mail1", "web1", "web2"] {
        assert!(can_read(&p, who, file), "{who}");
    }

    // A tag that gets another host is a change of readers.
    p.add_host("app1").ok();
    p.write(
        "Caravel.toml",
        "[tags]\nedge = [\"web*\", \"app1\"]\nnobody = []\n",
    );
    p.run(&["lint", "."])
        .fails_with("the readers of data/api.cvl do not match secrets.toml");
    p.rekey()
        .ok()
        // Who is new is not known here, so the admins are shown too.
        .says("admins, who can read every file: admin\n")
        .says("now only for: app1, db1, web1, web2");
    assert!(can_read(&p, "app1", file) && !can_read(&p, "mail1", file));

    p.run(&["secrets", "unshare", file, "web1"])
        .fails_with("not shared with \"web1\"")
        .fails_with("db1, @edge, @nobody");
    let unshare = ["secrets", "unshare", file, "@edge", "@nobody"];
    p.run(&unshare).fails_with("--yes");
    assert!(can_read(&p, "web1", file));
    p.run(&[&unshare[..], &["--yes"]].concat())
        .ok()
        .says("- app1  - web1  - web2  (already: db1)")
        .says("warning: web1 could read the secrets in these files");
    assert!(!can_read(&p, "web1", file) && can_read(&p, "db1", file));
    p.run(&["secrets", "unshare", file, "db1", "--yes"]).ok();
    assert!(!p.read("secrets.toml").contains("\"data/api.cvl\" = ["));
    assert!(!can_read(&p, "db1", file) && can_read(&p, "admin", file));
    p.run(&["lint", "."]).ok();
}

/// It is fine to prepare something for a host that is still to come, and a mistake is seen.
#[test]
fn a_file_can_be_shared_before_the_host_is_there() {
    let p = fleet();
    for reader in ["mail7", "mail*"] {
        p.run(&["secrets", "share", "data/mail.cvl", reader])
            .ok()
            .says(&format!("warning: no host has a key for \"{reader}\" yet"));
    }
    p.edit(
        "data/mail.cvl",
        &format!("return caravel.encrypt(\"{PLAIN}\")"),
    )
    .ok();
    p.run(&["lint", "."])
        .ok()
        .says("warning: no host has a key for \"mail7\", which shares data/mail.cvl");
    p.add_host("mail7").ok().says("+ mail7\n");
    assert!(can_read(&p, "mail7", "data/mail.cvl"));
    assert!(!p.run(&["lint", "."]).ok().output.contains("warning"));
}

#[test]
fn every_host_can_read_what_is_common() {
    let p = fleet();
    let code = format!("return caravel.encrypt(\"{PLAIN}\")");
    for file in ["data/common.cvl", "data/common/tls.cvl"] {
        p.edit(file, &code).ok().says("can be read by: db1, web1");
    }
    p.add_host("web2").ok();
    for file in ["data/common.cvl", "data/common/tls.cvl"] {
        assert!(can_read(&p, "web2", file) && can_read(&p, "db1", file));
    }
    let key = p.new_key("common");
    p.run(&["secrets", "host", "add", "common", &key])
        .fails_with("no host can be called common");
    p.change_secrets("[hosts]\n", &format!("[hosts]\ncommon = \"{key}\"\n"));
    p.run(&["lint", "."]).fails_with("common");
}

#[test]
fn a_key_can_be_piped_from_another_machine() {
    let p = fleet();
    let key = p.new_key("web2");
    let add = ["secrets", "host", "add", "web2", "-", "--yes"];
    // Standard output has the key and nothing else.
    let shown = p.command_as("web2", &["secrets", "key", "show"]).output();
    assert_eq!(shown.unwrap().stdout, format!("{key}\n").as_bytes());

    for (input, says) in [
        ("", "no public key"),
        ("sudo: a password is required\n", "not a public key"),
        ("ssh-ed25519 AAAA web2\n", "key for SSH"),
        ("age1qqqq\n", "not complete"),
    ] {
        with_input(&p, &add, input).fails_with(says);
    }
    let other = p.new_key("other");
    with_input(&p, &add, &format!("{key}\n{other}\n")).fails_with("more than one");
    assert!(!p.read("secrets.toml").contains("web2"));

    // A greeting around it, and the line ends of a terminal, do no harm.
    with_input(&p, &add, &format!("Welcome aboard!\r\n{key}\r\n")).ok();
    assert!(
        p.read("secrets.toml")
            .contains(&format!("web2 = \"{key}\""))
    );
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
}

/// The input is the key, so the question has to go to the terminal. `setsid` gives the commands one of their own.
#[cfg(target_os = "linux")]
#[test]
fn it_also_asks_when_the_key_is_piped() {
    let p = fleet();
    p.new_key("web2");
    let key = p.home("web2").join(".config/caravel/key.txt");
    let add = format!(
        "{0} secrets key show --key-file {1} | {0} secrets host add web2 -",
        env!("CARGO_BIN_EXE_caravel"),
        key.display()
    );
    let before = state(&p);
    for (answer, done) in [("n\n", false), ("y\n", true)] {
        let pty = nix::pty::openpty(None, None).unwrap();
        fs::File::from(pty.master.try_clone().unwrap())
            .write_all(answer.as_bytes())
            .unwrap();
        let env = p.command_as("admin", &[]);
        let env = env.get_envs().filter_map(|(k, v)| Some((k, v?)));
        let mut command = std::process::Command::new("setsid");
        command
            .args(["--wait", "--ctty", "sh", "-c", &add])
            .envs(env)
            .current_dir(p.root("repo"))
            .stdin(Stdio::from(pty.slave));
        let run = p.finished(command.output().unwrap());
        assert_eq!(run.success, done, "{}", run.output);
        let says = match done {
            true => "added web2 to [hosts] in secrets.toml",
            false => "nothing changed",
        };
        run.says(says);
        assert_eq!(state(&p) != before, done);
    }
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
}

#[test]
fn a_private_key_is_refused_and_not_repeated() {
    let p = fleet();
    let file = fs::read_to_string(p.home("web1").join(".config/caravel/key.txt")).unwrap();
    let private = file.lines().last().unwrap();
    assert!(private.starts_with("AGE-SECRET-KEY-"));
    let before = state(&p);
    let lower = private.to_lowercase();
    let quoted = format!("web2 = '{private}'");
    for group in ["host", "admin"] {
        for args in [
            &["add", "web2", private][..],
            &["add", "web2", &lower],
            &["add", "web2", &quoted],
            &["add", "web2", &file],
            &["add", private, "web2"],
            &["remove", private],
        ] {
            let run = p.run(&[&["secrets", group][..], args].concat());
            run.fails_with("that is a private key");
            let shown = run.output.to_uppercase();
            assert!(!shown.contains(&private[15..30]), "{}", run.output);
        }
        let add = ["secrets", group, "add", "web2", "-"];
        let run = with_input(&p, &add, &file);
        run.fails_with("that is a private key");
        assert!(!run.output.contains(&private[15..30]), "{}", run.output);
    }
    // Anything else that was pasted by mistake is not repeated either.
    let run = p.run(&["secrets", "host", "add", "web2", "hunter2hunter2"]);
    run.fails_with("not a public key");
    assert!(!run.output.contains("hunter2"), "{}", run.output);
    let share = p.run(&["secrets", "share", "data/x.cvl", private]);
    share.fails_with("that is a private key");
    assert_eq!(state(&p), before);
}

#[test]
fn names_that_could_mislead_are_refused() {
    let p = fleet();
    let key = p.new_key("web2");
    for name in [
        "",
        "../web1",
        "web1/x",
        "web 2",
        "web*",
        "*",
        "web2\n[admins]\nevil",
        "w\u{435}b1",
        "web2\x1b[2K",
        "web\"2",
        ".",
    ] {
        let run = p.run(&["secrets", "host", "add", name, &key]);
        assert!(
            !run.success && !run.output.contains('\x1b'),
            "{name:?}: {}",
            run.output
        );
    }
    let run = p.run(&["secrets", "host", "add", "web2.example.org", &key]);
    run.fails_with("short name");
    for name in [
        "",
        " mary",
        "gra\nce",
        "mary\u{202e}",
        "a/b",
        "\"x\"",
        &"x".repeat(65),
    ] {
        let run = p.run(&["secrets", "admin", "add", name, &key]);
        run.fails_with("the name of an admin");
    }
    assert!(!p.read("secrets.toml").contains(&key));

    // One that needs quotes in TOML is fine.
    let mary = p.new_key("mary");
    p.run(&[
        "secrets",
        "admin",
        "add",
        "mary@example.org",
        &mary,
        "--yes",
    ])
    .ok();
    p.run(&["secrets", "admin", "remove", "mary@example.org", "--yes"])
        .ok();
    p.run(&["lint", "."]).ok();
}

#[test]
fn one_key_is_not_given_two_names() {
    let p = fleet();
    let (admin, web1) = (p.new_key("admin"), p.new_key("web1"));
    let before = state(&p);
    for (group, name, key, says) in [
        // The admin ran `key show` on the wrong machine.
        (
            "host",
            "web2",
            &admin,
            "that is the key of admin, in [admins] in secrets.toml",
        ),
        (
            "host",
            "web2",
            &web1,
            "that is the key of web1, in [hosts] in secrets.toml",
        ),
        // This would let web1 read everything.
        ("admin", "mary", &web1, "that is the key of web1"),
    ] {
        p.run(&["secrets", group, "add", name, key])
            .fails_with(says);
    }
    let new = p.new_key("new");
    p.run(&["secrets", "admin", "add", "web1", &new])
        .fails_with("web1 is in [hosts] in secrets.toml already");
    p.run(&["secrets", "host", "add", "db1", &web1, "--replace"])
        .fails_with("that is the key of web1");
    assert_eq!(state(&p), before);
}

#[test]
fn another_key_needs_an_explicit_choice() {
    let p = fleet();
    let new = p.new_key("new-web1");
    let before = state(&p);
    let add = ["secrets", "host", "add", "web1", &new];
    p.run(&add).fails_with("--replace");
    // A slip in the name must not add a host.
    p.run(&["secrets", "host", "add", "wbe1", &new, "--replace"])
        .fails_with("no key to replace");
    assert_eq!(state(&p), before);

    let run = p.run(&[&add[..], &["--replace", "--yes"]].concat());
    run.ok()
        .says("replaced the key of web1 in [hosts]")
        .says("+ web1 (new key)")
        .says("whoever has the old key of web1 could read the secrets");
    assert!(can_read(&p, "new-web1", "data/web1.cvl"));
    assert!(can_read(&p, "new-web1", "data/smtp.cvl"));
    assert!(!can_read(&p, "web1", "data/web1.cvl"));
    assert!(!can_read(&p, "web1", "data/smtp.cvl"));
    p.run(&["lint", "."]).ok();
}

#[test]
fn removing_a_host_takes_its_access_and_says_what_to_change() {
    let p = fleet();
    p.add_host("web2").ok();
    p.run(&["secrets", "share", "data/db.cvl", "web1", "db1"])
        .ok();
    p.run(&["secrets", "share", "data/only.cvl", "web1"]).ok();
    let before = state(&p);
    p.run(&["secrets", "host", "remove", "web7", "--yes"])
        .fails_with("web7 is not in [hosts] in secrets.toml");
    let remove = ["secrets", "host", "remove", "web1"];
    p.run(&remove)
        .fails_with("--yes")
        .fails_with("data/smtp.cvl                  - web1  (already: web2)")
        .fails_with("warning: web1 could read the secrets in these files")
        .fails_with("  data/web1.cvl");
    assert_eq!(state(&p), before);
    p.run(&[&remove[..], &["--yes"]].concat())
        .ok()
        .says("removed web1 from [hosts] in secrets.toml")
        .says("took web1 out of the lists of: data/db.cvl, data/only.cvl");
    assert!(!can_read(&p, "web1", "data/smtp.cvl"));
    assert!(!can_read(&p, "web1", "data/web1.cvl"));
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
    assert_eq!(state(&p)[2], before[2], "web1 could not read that");
    let text = p.read("secrets.toml");
    assert!(
        !text.contains("web1") && !text.contains("only.cvl"),
        "{text}"
    );
    assert!(text.contains("\"data/db.cvl\" = [\"db1\"]"), "{text}");
    // Nobody but the user changes `Caravel.toml`.
    p.write(
        "Caravel.toml",
        "[tags]\nold = [\"db1\"]\nweb = [\"web*\"]\n",
    );
    let gone = p.new_key("mail1");
    p.run(&["secrets", "host", "add", "mail1", &gone]).ok();
    p.write(
        "Caravel.toml",
        "[tags]\nold = [\"mail1\", \"db1\"]\nmail = [\"mail*\"]\n",
    );
    p.run(&["secrets", "host", "remove", "mail1", "--yes"])
        .ok()
        .says("warning: mail1 is still in [tags] in Caravel.toml, in: old. Take it out there too");
    // Its own file stays, for the admins.
    assert!(can_read(&p, "admin", "data/web1.cvl"));
    p.run(&["lint", "."])
        .ok()
        .says("warning: no host can read data/web1.cvl yet");
}

#[test]
fn admins_come_and_go_but_never_the_last_one() {
    let p = fleet();
    let before = state(&p);
    p.run(&["secrets", "admin", "remove", "admin", "--yes"])
        .fails_with("admin is the only one");
    assert_eq!(state(&p), before);

    let mary = p.new_key("mary");
    p.run(&["secrets", "admin", "add", "mary", &mary, "--yes"])
        .ok();
    p.run(&["secrets", "admin", "remove", "admin", "--yes"])
        .ok()
        .says("  data/db1.cvl");
    for file in ["data/web1.cvl", "data/db1.cvl", "data/smtp.cvl"] {
        assert!(!can_read(&p, "admin", file) && can_read(&p, "mary", file));
    }
    assert!(can_read(&p, "web1", "data/web1.cvl"));

    // Whoever is out cannot come back alone.
    let own = p.new_key("admin");
    let add = ["secrets", "admin", "add", "admin", &own, "--yes"];
    let before = state(&p);
    p.run(&add).fails_with("your key cannot open data/db1.cvl");
    assert_eq!(state(&p), before);
    p.run_as("mary", &add).ok();
    assert!(can_read(&p, "admin", "data/web1.cvl"));
}

/// A host can read some files, and so give these to others, but not the rest.
#[test]
fn nobody_gives_what_they_cannot_read() {
    let p = fleet();
    let key = p.new_key("web2");
    let before = state(&p);
    let add = ["secrets", "host", "add", "web2", &key, "--yes"];
    p.run_as("nobody", &add).fails_with("no private key");
    p.run_as("db1", &add)
        .fails_with("your key cannot open data/smtp.cvl, which is for: web1");
    let admin = ["secrets", "admin", "add", "db1x", &key, "--yes"];
    p.run_as("db1", &admin).fails_with("your key cannot open");
    assert_eq!(state(&p), before);
}

#[test]
fn a_failure_halfway_leaves_everything_as_it_was() {
    // Root can write anywhere.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let p = fleet();
    p.write("plain", PLAIN);
    let file = "data/web1/x.age";
    fs::create_dir(p.root("repo/data/web1")).unwrap();
    p.run(&["secrets", "encrypt", "--to", file, "--file", "plain"])
        .ok();
    p.add_host("web2").ok();
    // Every file that `web1` could read is encrypted again.
    let remove = ["secrets", "host", "remove", "web1", "--yes"];
    let before = state(&p);

    // One value that cannot be opened, before anything is written.
    let damaged = before[1].replace("secret(\"YWdl", "secret(\"YWdx");
    p.write("data/web1.cvl", &damaged);
    p.run(&remove).fails_with("data/web1.cvl");
    p.write("data/web1.cvl", &before[1]);
    assert_eq!(state(&p), before);

    // A folder that cannot be written, after others were.
    let sealed = fs::read(p.root("repo").join(file)).unwrap();
    let folder = p.root("repo/data/web1");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let run = p.run(&remove);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    run.fails_with("x.age");
    assert_eq!(state(&p), before);
    assert_eq!(fs::read(p.root("repo").join(file)).unwrap(), sealed);
    p.run(&remove).ok();
    p.run(&["lint", "."]).ok();
}

/// Someone saves `secrets.toml` while the question waits for its answer.
#[test]
fn a_change_during_the_question_is_not_overwritten() {
    let p = fleet();
    let key = p.new_key("web2");
    let pty = nix::pty::openpty(None, None).unwrap();
    let mut command = p.command_as("admin", &["secrets", "host", "add", "web2", &key]);
    let mut child = command
        .stdin(Stdio::from(pty.slave))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = child.stderr.take().unwrap();
    let mut shown = String::new();
    let mut part = [0; 4096];
    while !shown.contains("[y/N]") {
        let n = errors.read(&mut part).unwrap();
        assert!(n > 0, "it ended without a question: {shown}");
        shown += &String::from_utf8_lossy(&part[..n]);
    }
    let changed = p.read("secrets.toml") + "# A late thought.\n";
    p.write("secrets.toml", &changed);
    let before = state(&p);
    fs::File::from(pty.master).write_all(b"y\n").unwrap();
    errors.read_to_string(&mut shown).unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(shown.contains("changed in the meantime"), "{shown}");
    assert_eq!(state(&p), before);
}

/// What the editor of `secrets edit` leaves, after `meanwhile` ran while it was open.
fn edit_during(p: &Project, meanwhile: &str) -> Run {
    let script = format!(
        "set -e\n{meanwhile}\ncat > \"$1\" <<'END'\nreturn {{ password = caravel.encrypt(\"new-s3cret-value\") }}\nEND\n"
    );
    fs::write(p.root("editor.sh"), script).unwrap();
    p.run(&["secrets", "edit", "data/smtp.cvl"])
}

#[test]
fn a_host_that_was_removed_during_an_edit_stays_out() {
    let p = fleet();
    p.add_host("web2").ok();
    assert!(can_read(&p, "web1", "data/smtp.cvl"));
    let caravel = env!("CARGO_BIN_EXE_caravel");
    edit_during(&p, &format!("{caravel} secrets host remove web1 --yes")).ok();
    assert!(!can_read(&p, "web1", "data/smtp.cvl"));
    for reader in ["web2", "admin"] {
        assert!(can_read(&p, reader, "data/smtp.cvl"), "{reader}");
    }
}

#[test]
fn an_edit_does_not_overwrite_another_one() {
    let p = fleet();
    edit_during(&p, "echo '-- of somebody else' >> data/smtp.cvl")
        .fails_with("data/smtp.cvl was changed in the meantime, so it was not saved");
    assert!(p.read("data/smtp.cvl").ends_with("-- of somebody else\n"));
}

/// People write TOML in many ways, and what they wrote around the keys has to stay.
#[test]
fn every_way_to_write_the_file_is_kept() {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", "")]);
    let keys = ["a", "b", "c", "d"].map(|who| p.new_key(who));
    let [blackbeard, web1, web2, web3] = &keys;
    let table = format!(
        "# Top.\n[admins] # people\nblackbeard = \"{blackbeard}\" # me\n\n\
         # Machines.\n[hosts]\n# The old one,\nweb1 = \"{web1}\" # in the cellar\n# and the new.\n\
         \"web2\" = '{web2}'\n\n[files] # by hand\n# End.\n"
    );
    let inline = format!(
        "admins = {{ blackbeard = \"{blackbeard}\" }} # me\nhosts = {{ web1 = \"{web1}\", web2 = \"{web2}\" }}\n# End.\n"
    );
    let dotted = format!(
        "admins.blackbeard = \"{blackbeard}\"\nhosts.web1 = \"{web1}\"\nhosts.web2 = \"{web2}\"\n# End.\n"
    );
    let few = format!("[admins]\nblackbeard = \"{blackbeard}\"\n# End.\n");
    for text in [&table, &inline, &dotted, &few] {
        p.write("secrets.toml", text);
        if !text.contains(web1.as_str()) {
            for (name, key) in [("web1", web1), ("web2", web2)] {
                p.run(&["secrets", "host", "add", name, key]).ok();
            }
        }
        p.run(&["secrets", "host", "add", "web3", web3]).ok();
        p.run(&["secrets", "host", "remove", "web1"]).ok();
        let new = p.new_key("e");
        p.run(&["secrets", "host", "add", "web2", &new, "--replace"])
            .ok();
        let now = p.read("secrets.toml");
        for comment in text
            .lines()
            .filter_map(|l| l.split_once('#'))
            .map(|(_, c)| c)
        {
            assert!(
                now.contains(comment) || comment == " in the cellar",
                "{comment}: {now}"
            );
        }
        let list = p.run(&["secrets", "host", "list", "--output", "json"]);
        let list: serde_json::Value = serde_json::from_str(&list.ok().output).unwrap();
        let wanted = serde_json::json!([
            { "name": "web2", "public_key": new }, { "name": "web3", "public_key": web3 },
        ]);
        assert_eq!(list, wanted, "{now}");
    }
    // A mistake in the file is reported, and it stays as it is.
    for broken in ["[hosts\n", "hosts = 1\n", "hosts = [\"web1\"]\n"] {
        p.write("secrets.toml", broken);
        p.run(&["secrets", "host", "add", "web1", web1])
            .fails_with("secrets.toml");
        assert_eq!(p.read("secrets.toml"), broken);
    }
}

#[test]
fn status_tells_who_can_read_what() {
    let p = fleet();
    p.run_as("nobody", &["secrets", "status"])
        .ok()
        .says("admins: admin\nhosts:  db1, web1\n")
        .says("data/smtp.cvl  web1\n");
    let web2 = p.new_key("web2");
    p.change_secrets("[hosts]\n", &format!("[hosts]\nweb2 = \"{web2}\"\n"));
    p.write("data/new.cvl", "return caravel.encrypt(\"x\")\n");
    let run = p.run(&["secrets", "status"]);
    run.ok()
        .says(
            "data/smtp.cvl  web1, web2  (does not match secrets.toml: run `caravel secrets rekey`)",
        )
        .says("data/new.cvl   admins only  (not encrypted yet)");
    let run = p.run(&["secrets", "status", "--output", "json"]);
    let json: serde_json::Value = serde_json::from_str(&run.ok().output).unwrap();
    let files = json["files"].as_array().unwrap();
    let smtp = files.iter().find(|f| f["file"] == "data/smtp.cvl").unwrap();
    assert_eq!(smtp["out_of_date"], true);
    assert_eq!(json["hosts"]["web2"], web2);
}

#[test]
fn a_key_is_made_once() {
    let p = Project::new(&[("init.cvl", "")]);
    let create = ["secrets", "key", "create"];
    p.run(&["secrets", "key", "show"])
        .fails_with("`caravel secrets key create` makes one");
    let file = p.home("admin").join(".config/caravel/key.txt");
    let run = p.run(&create);
    run.ok().says("key.txt (keep it safe)");
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    let made = fs::read_to_string(&file).unwrap();
    let private = made.lines().last().unwrap();
    let again = p.run(&create);
    again.ok().says("already there");
    assert_eq!(fs::read_to_string(&file).unwrap(), made);
    let shown = p.run(&["secrets", "key", "show", "--output", "json"]);
    let json: serde_json::Value = serde_json::from_str(&shown.ok().output).unwrap();
    assert!(json[0]["public_key"].as_str().unwrap().starts_with("age1"));
    for run in [&run, &again, &shown] {
        assert!(!run.output.contains(private), "{}", run.output);
    }

    // For a machine that is not there yet, by whoever will set it up.
    let other = p.root("web7.key").display().to_string();
    let args = ["secrets", "key", "create", "--host", "--key-file", &other];
    p.run(&args).ok();
    assert_eq!(mode(std::path::Path::new(&other)), 0o600);
    p.run(&["secrets", "key", "show", "--key-file", &other])
        .ok()
        .says("age1");
}

/// Was a bug: `encrypt --to` puts the key in a file before it has a value, and such a file kept its key.
#[test]
fn a_file_with_only_its_key_gets_a_new_one_too() {
    let p = fleet();
    p.add_host("web2").ok();
    let file = "data/smtp.cvl";
    p.remove(file);
    with_input(&p, &["secrets", "encrypt", "--to", file], "first-s3cret\n").ok();
    let before = p.read(file);
    assert!(before.contains("caravel.unlock") && !before.contains("caravel.secret"));
    p.run(&["secrets", "host", "remove", "web2", "--yes"])
        .ok()
        .says("data/smtp.cvl                  - web2");
    let add = |text: &str| {
        let code = text.replace(
            "return {\n",
            &format!("return {{ p = caravel.encrypt(\"{PLAIN}\"),\n"),
        );
        assert_ne!(code, text);
        fs::write(p.root("repo").join(file), code).unwrap();
    };
    add(&p.read(file));
    p.run(&["secrets", "encrypt"]).ok();
    assert!(!can_read(&p, "web2", file) && can_read(&p, "web1", file));

    // By hand, with the old key.
    p.write(file, &before);
    p.run(&["lint", "."])
        .fails_with("the readers of data/smtp.cvl do not match");
    p.run(&["secrets", "status"])
        .ok()
        .says("does not match secrets.toml");
    p.rekey().ok().says("data/smtp.cvl");
    p.run(&["lint", "."]).ok();
}

/// Was a bug: a mistake in one file hid that others were out of date.
#[test]
fn status_has_every_mistake() {
    let p = fleet();
    p.change_secrets("[\"web*\"]", "[\"db1\"]");
    let text = p.read("data/db1.cvl");
    let call = &text[..text.find("return").unwrap()];
    p.write("data/db1.cvl", &format!("{call}{text}"));
    p.write("data/web1/new.cvl", "return caravel.encrypt(\"waits\")\n");
    let both = [
        ("data/db1.cvl", "there is a second caravel.unlock"),
        (
            "data/smtp.cvl",
            "does not match secrets.toml: run `caravel secrets rekey`",
        ),
        ("data/web1/new.cvl", "not encrypted yet"),
    ];
    let status = p.run(&["secrets", "status"]);
    for (file, says) in both {
        let line = status
            .ok()
            .output
            .lines()
            .find(|line| line.starts_with(file));
        assert!(line.unwrap().contains(says), "{}", status.output);
    }
    let run = p.run(&["secrets", "status", "--output", "json"]);
    let json: serde_json::Value = serde_json::from_str(&run.ok().output).unwrap();
    let of = |name: &str| {
        let files = json["files"].as_array().unwrap();
        files.iter().find(|f| f["file"] == name).unwrap().clone()
    };
    assert!(
        of("data/db1.cvl")["error"]
            .as_str()
            .unwrap()
            .contains("second")
    );
    assert_eq!(
        of("data/db1.cvl")["readers"],
        serde_json::json!(["admin", "db1"])
    );
    assert_eq!(of("data/smtp.cvl")["out_of_date"], true);
    assert_eq!(of("data/web1/new.cvl")["waiting"], true);
    // `lint` has all of them as well, and nothing is changed before they are gone.
    p.run(&["lint", "."])
        .fails_with("there is a second caravel.unlock")
        .fails_with("the readers of data/smtp.cvl do not match")
        .fails_with("data/web1/new.cvl has a value that is not encrypted yet");
    let before = state(&p);
    p.rekey().fails_with("there is a second caravel.unlock");
    assert_eq!(state(&p), before);
}
