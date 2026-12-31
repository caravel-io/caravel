//! `caravel secrets key`, `host`, `admin` and `status`: who gets access, and who does not.

mod common;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::Stdio;

use common::{Project, Run};

const PLAIN: &str = "s3cret-value";

/// One admin and two hosts, each with a secret, and a file for all that are called `web*`.
fn fleet() -> Project {
    let p = Project::new(&[("Caravel.toml", "# The fleet.\n"), ("init.cvl", "")]);
    p.run(&["secrets", "init", "--name", "admin"]).ok();
    add_host(&p, "web1").ok();
    add_host(&p, "db1").ok();
    let config =
        p.read("Caravel.toml") + "\n[secrets.shared]\n\"data/smtp.cvl\" = [\"web*\"] # all\n";
    p.write("Caravel.toml", &config);
    for file in ["web1", "db1", "smtp"] {
        let code = format!("return {{ p = caravel.encrypt(\"{file}-{PLAIN}\") }}");
        p.edit(&format!("data/{file}.cvl"), &code).ok();
    }
    p
}

fn add_host(p: &Project, name: &str) -> Run {
    let key = p.new_key(name);
    p.run(&["secrets", "host", "add", name, &key, "--yes"])
}

fn can_read(p: &Project, who: &str, file: &str) -> bool {
    let run = p.run_as(who, &["secrets", "decrypt", file]);
    assert_eq!(run.success, run.output.contains(PLAIN), "{}", run.output);
    run.success
}

/// Everything that a command could have changed.
fn state(p: &Project) -> Vec<String> {
    let files = [
        "Caravel.toml",
        "secrets.lock",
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
fn adding_a_host_shows_what_it_gets_asks_and_encrypts_again() {
    let p = fleet();
    let key = p.new_key("web2");
    let before = state(&p);
    let add = ["secrets", "host", "add", "web2", &key];

    // Without anyone to ask, and after a no, nothing changes.
    p.run(&add).fails_with("--yes");
    assert_eq!(state(&p), before);
    for answer in ["n\n", "\n", "yep\n"] {
        at_terminal(&p, "admin", &add, answer).fails_with("nothing changed");
        assert_eq!(state(&p), before);
    }

    let run = at_terminal(&p, "admin", &add, "y\n");
    run.ok()
        .says("data/smtp.cvl")
        .says("+ web2  (already: admin, web1)")
        .says(&key)
        .says("added web2 to [secrets.hosts] in Caravel.toml, and encrypted 1 file again");
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
    assert!(!can_read(&p, "web2", "data/web1.cvl"));
    assert!(can_read(&p, "web1", "data/smtp.cvl"));
    p.run(&["lint", "."]).ok();

    // The comments, and all that was written by hand, are still there.
    let config = p.read("Caravel.toml");
    assert!(config.starts_with("# The fleet.\n"), "{config}");
    assert!(config.contains("[\"web*\"] # all\n"), "{config}");

    // Once more is no change.
    let before = state(&p);
    p.run(&add).ok().says("already");
    assert_eq!(state(&p), before);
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
    assert!(!p.read("Caravel.toml").contains("web2"));

    // A greeting around it, and the line ends of a terminal, do no harm.
    with_input(&p, &add, &format!("Welcome aboard!\r\n{key}\r\n")).ok();
    assert!(
        p.read("Caravel.toml")
            .contains(&format!("web2 = \"{key}\""))
    );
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
            ["add", "web2", private],
            ["add", "web2", &lower],
            ["add", "web2", &quoted],
            ["add", "web2", &file],
            ["add", private, "web2"],
            ["remove", private, "--yes"],
        ] {
            let run = p.run(&[&["secrets", group][..], &args].concat());
            run.fails_with("that is a private key");
            let shown = run.output.to_uppercase();
            assert!(!shown.contains(&private[15..30]), "{}", run.output);
        }
        let add = ["secrets", group, "add", "web2", "-", "--yes"];
        let run = with_input(&p, &add, &file);
        run.fails_with("that is a private key");
        assert!(!run.output.contains(&private[15..30]), "{}", run.output);
    }
    // Anything else that was pasted by mistake is not repeated either.
    let run = p.run(&["secrets", "host", "add", "web2", "hunter2hunter2"]);
    run.fails_with("not a public key");
    assert!(!run.output.contains("hunter2"), "{}", run.output);
    let init = p.run(&["secrets", "init", "--name", private]);
    init.fails_with("that is a private key");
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
        "web2\n[secrets.admins]\nevil",
        "w\u{435}b1",
        "web2\x1b[2K",
        "web\"2",
        ".",
    ] {
        let run = p.run(&["secrets", "host", "add", name, &key, "--yes"]);
        assert!(
            !run.success && !run.output.contains('\x1b'),
            "{name:?}: {}",
            run.output
        );
    }
    let run = p.run(&["secrets", "host", "add", "web2.example.org", &key, "--yes"]);
    run.fails_with("short name");
    for name in [
        "",
        " grace",
        "gra\nce",
        "grace\u{202e}",
        "a/b",
        "\"x\"",
        &"x".repeat(65),
    ] {
        let run = p.run(&["secrets", "admin", "add", name, &key, "--yes"]);
        run.fails_with("the name of an admin");
    }
    assert!(!p.read("Caravel.toml").contains(&key));

    // One that needs quotes in TOML is fine.
    let grace = p.new_key("grace");
    p.run(&[
        "secrets",
        "admin",
        "add",
        "grace@example.org",
        &grace,
        "--yes",
    ])
    .ok();
    p.run(&["secrets", "admin", "remove", "grace@example.org", "--yes"])
        .ok();
    p.run(&["lint", "."]).ok();
}

/// Somebody else's line came in with a merge. A command for `web2` must not carry it along.
#[test]
fn only_the_one_that_is_named_gets_access() {
    let p = fleet();
    // Nothing else may keep `db1` from being removed.
    fs::remove_file(p.root("repo/data/db1.cvl")).unwrap();
    p.run(&["secrets", "sync", "--yes"]).ok();
    let (web2, evil) = (p.new_key("web2"), p.new_key("evil"));
    let clean = p.read("Caravel.toml");
    let add = ["secrets", "host", "add", "web2", &web2, "--yes"];

    for config in [
        clean.replace(
            "[secrets.admins]\n",
            &format!("[secrets.admins]\nevil = \"{evil}\"\n"),
        ),
        clean.replace(
            "[secrets.hosts]\n",
            &format!("[secrets.hosts]\nweb9 = \"{evil}\"\n"),
        ),
        // The key of a host that is there already.
        clean.replace(&p.new_key("web1"), &evil),
    ] {
        assert_ne!(config, clean);
        p.write("Caravel.toml", &config);
        let before = state(&p);
        p.run(&add).fails_with("nobody has confirmed yet");
        p.run(&["secrets", "host", "remove", "db1", "--yes"])
            .fails_with("nobody has confirmed yet");
        let admin = p.new_key("grace");
        p.run(&["secrets", "admin", "add", "grace", &admin, "--yes"])
            .fails_with("nobody has confirmed yet");
        assert_eq!(state(&p), before);
        assert!(!can_read(&p, "evil", "data/smtp.cvl"));
    }

    // In the lock too, it looks confirmed. But the files are not encrypted for it.
    let line = format!("evil = \"{evil}\"\n");
    let admins = clean.replace("[secrets.admins]\n", &format!("[secrets.admins]\n{line}"));
    p.write("Caravel.toml", &admins);
    let lock = p.read("secrets.lock");
    let forged: String = lock
        .lines()
        .map(|l| match l.starts_with('[') {
            true => format!("{l}\n{line}"),
            false => format!("{l}\n"),
        })
        .collect();
    p.write("secrets.lock", &forged);
    p.run(&add)
        .fails_with("encrypted for others than secrets.lock says");
    assert!(!can_read(&p, "evil", "data/smtp.cvl"));

    // A lost lock says nothing about anyone.
    p.write("Caravel.toml", &clean);
    fs::remove_file(p.root("repo/secrets.lock")).unwrap();
    p.run(&add).fails_with("caravel secrets sync");
    p.write("secrets.lock", &lock);
    p.run(&add).ok();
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
            "that is the key of admin, in [secrets.admins]",
        ),
        (
            "host",
            "web2",
            &web1,
            "that is the key of web1, in [secrets.hosts]",
        ),
        // This would let web1 read everything.
        ("admin", "grace", &web1, "that is the key of web1"),
    ] {
        p.run(&["secrets", group, "add", name, key, "--yes"])
            .fails_with(says);
    }
    let new = p.new_key("new");
    p.run(&["secrets", "admin", "add", "web1", &new, "--yes"])
        .fails_with("web1 is in [secrets.hosts] already");
    p.run(&["secrets", "host", "add", "db1", &web1, "--replace", "--yes"])
        .fails_with("that is the key of web1");
    assert_eq!(state(&p), before);
}

#[test]
fn another_key_needs_an_explicit_choice() {
    let p = fleet();
    let new = p.new_key("new-web1");
    let before = state(&p);
    let add = ["secrets", "host", "add", "web1", &new, "--yes"];
    p.run(&add).fails_with("--replace");
    // A slip in the name must not add a host.
    p.run(&["secrets", "host", "add", "wbe1", &new, "--yes", "--replace"])
        .fails_with("no key to replace");
    assert_eq!(state(&p), before);

    let run = p.run(&[&add[..], &["--replace"]].concat());
    run.ok()
        .says("+ web1 (new key)")
        .says("whoever has the old key could read the secrets")
        .says("replaced the key of web1");
    assert!(can_read(&p, "new-web1", "data/web1.cvl"));
    assert!(can_read(&p, "new-web1", "data/smtp.cvl"));
    assert!(!can_read(&p, "web1", "data/web1.cvl"));
    assert!(!can_read(&p, "web1", "data/smtp.cvl"));
    p.run(&["lint", "."]).ok();
}

#[test]
fn removing_a_host_takes_its_access_and_says_what_to_change() {
    let p = fleet();
    let before = state(&p);
    let remove = ["secrets", "host", "remove", "web1", "--yes"];
    // Its own file would be left with nobody to read it, and is not deleted by itself.
    p.run(&remove)
        .fails_with("no other host can read data/smtp.cvl, data/web1.cvl");
    p.run(&["secrets", "host", "remove", "web7", "--yes"])
        .fails_with("not in [secrets.hosts]");
    assert_eq!(state(&p), before);

    add_host(&p, "web2").ok();
    fs::remove_file(p.root("repo/data/web1.cvl")).unwrap();
    p.run(&remove[..4]).fails_with("--yes");
    let run = p.run(&remove);
    run.ok()
        .says("warning: web1 could read the secrets in these files")
        .says("  data/smtp.cvl")
        .says("  data/web1.cvl")
        .says("removed web1 from [secrets.hosts]");
    assert!(!can_read(&p, "web1", "data/smtp.cvl"));
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
    assert!(!p.read("secrets.lock").contains("web1"));
    p.run(&["lint", "."]).ok();

    // A list that names the host is edited by hand.
    let config = p
        .read("Caravel.toml")
        .replace("[\"web*\"]", "[\"web2\", \"db1\"]");
    p.write("Caravel.toml", &config);
    p.run(&["secrets", "sync", "--yes"]).ok();
    p.run(&["secrets", "host", "remove", "web2", "--yes"])
        .fails_with("[secrets.shared] in Caravel.toml names web2, for data/smtp.cvl");
    assert_eq!(p.read("Caravel.toml"), config);
}

#[test]
fn admins_come_and_go_but_never_the_last_one() {
    let p = fleet();
    let before = state(&p);
    p.run(&["secrets", "admin", "remove", "admin", "--yes"])
        .fails_with("the only admin");
    assert_eq!(state(&p), before);

    let grace = p.new_key("grace");
    p.run(&["secrets", "admin", "add", "grace", &grace, "--yes"])
        .ok()
        .says("grace will be able to read and change every secret")
        .says("encrypted 3 files again");
    for file in ["data/web1.cvl", "data/db1.cvl", "data/smtp.cvl"] {
        assert!(can_read(&p, "grace", file));
    }
    // Removing yourself is possible, but not without being told.
    let run = p.run(&["secrets", "admin", "remove", "admin", "--yes"]);
    run.ok()
        .says("no longer that of an admin")
        .says("  data/db1.cvl");
    assert!(!can_read(&p, "admin", "data/web1.cvl"));
    assert!(can_read(&p, "grace", "data/web1.cvl"));
    assert!(can_read(&p, "web1", "data/web1.cvl"));

    // Who is no admin any more cannot come back alone.
    let before = state(&p);
    let own = p.new_key("admin");
    p.run(&["secrets", "admin", "add", "admin", &own, "--yes"])
        .fails_with("only an admin can do");
    p.run(&["secrets", "init", "--name", "admin"])
        .fails_with("has admins already: grace");
    assert_eq!(state(&p), before);

    // Removing somebody else needs no such warning.
    p.run_as(
        "grace",
        &["secrets", "admin", "add", "admin", &own, "--yes"],
    )
    .ok();
    let run = p.run_as("grace", &["secrets", "admin", "remove", "admin", "--yes"]);
    assert!(!run.ok().output.contains("no longer that of an admin"));
}

/// Access is only given by those who have it, whatever they can write.
#[test]
fn without_the_key_of_an_admin_nothing_changes() {
    let p = fleet();
    let before = state(&p);
    let key = p.new_key("web2");
    let add = ["secrets", "host", "add", "web2", &key, "--yes"];
    p.run_as("nobody", &add)
        .fails_with("nothing was changed")
        .fails_with("no private key");
    p.run_as("db1", &add)
        .fails_with("nothing was changed")
        .fails_with("cannot open");
    assert_eq!(state(&p), before);
    // `web2` can read the shared file too, so it has to be encrypted anew without `web1`.
    p.run(&add).ok();
    fs::remove_file(p.root("repo/data/web1.cvl")).unwrap();
    p.run(&["secrets", "sync", "--yes"]).ok();
    let before = state(&p);
    p.run_as("nobody", &["secrets", "host", "remove", "web1", "--yes"])
        .fails_with("nothing was changed")
        .fails_with("no private key");
    assert_eq!(state(&p), before);
}

#[test]
fn nothing_needs_a_key_while_nothing_is_encrypted() {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", "")]);
    let (web1, grace) = (p.new_key("web1"), p.new_key("grace"));
    p.run(&["secrets", "status"])
        .ok()
        .says("no file holds a secret yet");
    p.run_as(
        "nobody",
        &["secrets", "host", "add", "web1", &web1, "--yes"],
    )
    .ok()
    .says("There is no secret for web1 yet");
    p.run_as(
        "nobody",
        &["secrets", "admin", "add", "grace", &grace, "--yes"],
    )
    .ok();
    // Values that wait for their host do not get in the way.
    p.write(
        "data/web2.cvl",
        &format!("return {{ p = caravel.encrypt(\"{PLAIN}\") }}\n"),
    );
    let web2 = p.new_key("web2");
    p.run_as(
        "nobody",
        &["secrets", "host", "add", "web2", &web2, "--yes"],
    )
    .ok();
    p.run(&["secrets", "status"])
        .ok()
        .says("data/web2.cvl  grace, web2  (not encrypted yet)");
    assert!(!p.root("repo/secrets.lock").exists());
    // They were not encrypted on the side: that asks about its readers.
    assert!(p.read("data/web2.cvl").contains(PLAIN));
    p.run_as("nobody", &["secrets", "encrypt", "--yes"]).ok();
    assert!(can_read(&p, "web2", "data/web2.cvl"));
    assert!(can_read(&p, "grace", "data/web2.cvl"));
}

#[test]
fn a_failure_halfway_leaves_everything_as_it_was() {
    // Root can write anywhere.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let p = fleet();
    let grace = p.new_key("grace");
    let add = ["secrets", "admin", "add", "grace", &grace, "--yes"];

    // One value that cannot be opened, before anything is written.
    let before = state(&p);
    let other = p.read("data/db1.cvl");
    p.write("data/web1.cvl", &other);
    p.run(&add)
        .fails_with("nothing was changed")
        .fails_with("was encrypted for");
    p.write("data/web1.cvl", &before[2]);
    assert_eq!(state(&p), before);

    // A folder that cannot be written, after Caravel.toml was.
    fs::create_dir(p.root("repo/data/web1")).unwrap();
    p.write("plain", PLAIN);
    let file = "data/web1/x.age";
    p.run(&[
        "secrets", "encrypt", "--for", file, "--file", "plain", "--yes",
    ])
    .ok();
    let (before, sealed) = (state(&p), fs::read(p.root("repo").join(file)).unwrap());
    let folder = p.root("repo/data/web1");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let run = p.run(&add);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    run.fails_with("nothing was changed").fails_with("x.age");
    assert_eq!(state(&p), before);
    assert_eq!(fs::read(p.root("repo").join(file)).unwrap(), sealed);
    p.run(&["lint", "."]).ok();
    p.run(&add).ok();
}

/// Someone saves `Caravel.toml` while the question waits for its answer.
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
    let changed = p.read("Caravel.toml") + "# A late thought.\n";
    p.write("Caravel.toml", &changed);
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
    p.run(&["secrets", "edit", "data/smtp.cvl", "--yes"])
}

#[test]
fn a_host_that_was_removed_during_an_edit_stays_out() {
    let p = fleet();
    add_host(&p, "web2").ok();
    p.remove("data/web1.cvl");
    p.run(&["secrets", "sync", "--yes"]).ok();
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
    let p = Project::new(&[("init.cvl", "")]);
    let keys = ["a", "b", "c", "d"].map(|who| p.new_key(who));
    let [anne, web1, web2, web3] = &keys;
    let table = format!(
        "# Top.\nmanifest = \"init.cvl\"\n\n[secrets.admins] # people\nanne = \"{anne}\" # me\n\n\
         # Machines.\n[secrets.hosts]\n# The old one,\nweb1 = \"{web1}\" # in the cellar\n# and the new.\n\
         \"web2\" = '{web2}'\n\n[secrets.shared] # by hand\n# End.\n"
    );
    let inline = format!(
        "[secrets]\nadmins = {{ anne = \"{anne}\" }} # me\nhosts = {{ web1 = \"{web1}\", web2 = \"{web2}\" }}\n# End.\n"
    );
    let dotted = format!(
        "secrets.admins.anne = \"{anne}\"\nsecrets.hosts.web1 = \"{web1}\"\nsecrets.hosts.web2 = \"{web2}\"\n# End.\n"
    );
    let nested = format!("secrets = {{ admins = {{ anne = \"{anne}\" }} }}\n# End.\n");
    let bare = "# Only a comment".to_string();
    for text in [&table, &inline, &dotted, &nested, &bare] {
        p.write("Caravel.toml", text);
        if !text.contains(web1.as_str()) {
            for (name, key) in [("web1", web1), ("web2", web2)] {
                p.run(&["secrets", "host", "add", name, key, "--yes"]).ok();
            }
        }
        p.run(&["secrets", "host", "add", "web3", web3, "--yes"])
            .ok();
        p.run(&["secrets", "host", "remove", "web1", "--yes"]).ok();
        let new = p.new_key("e");
        p.run(&["secrets", "host", "add", "web2", &new, "--replace", "--yes"])
            .ok();
        let now = p.read("Caravel.toml");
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
    for broken in [
        "[secrets.hosts\n",
        "secrets = 1\n",
        "[secrets]\nhosts = [\"web1\"]\n",
    ] {
        p.write("Caravel.toml", broken);
        p.run(&["secrets", "host", "add", "web1", web1, "--yes"])
            .fails_with("Caravel.toml");
        assert_eq!(p.read("Caravel.toml"), broken);
    }
}

#[test]
fn status_tells_what_is_out_of_date() {
    let p = fleet();
    p.run_as("nobody", &["secrets", "status"])
        .ok()
        .says("admins: admin\nhosts:  db1, web1\n")
        .says("data/smtp.cvl  admin, web1\n");
    let (web2, clean) = (p.new_key("web2"), p.read("Caravel.toml"));
    let config = clean
        .replace(
            "[secrets.hosts]\n",
            &format!("[secrets.hosts]\nweb2 = \"{web2}\"\n"),
        )
        .replace("[\"web*\"]", "[\"web2\"]");
    p.write("Caravel.toml", &config);
    fs::remove_file(p.root("repo/data/db1.cvl")).unwrap();
    p.write("data/old.cvl", "return caravel.secret(\"x\")\n");
    let run = p.run(&["secrets", "status"]);
    run.ok()
        .says("data/smtp.cvl  admin, web2  (out of date: + web2 - web1)")
        .says("(deleted, but still in secrets.lock)")
        .says("nothing says who can read data/old.cvl");
    let run = p.run(&["secrets", "status", "--output", "json"]);
    let json: serde_json::Value = serde_json::from_str(&run.ok().output).unwrap();
    let smtp = &json["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["file"] == "data/smtp.cvl");
    assert_eq!(smtp.unwrap()["gains"], serde_json::json!(["web2"]));
    assert_eq!(json["hosts"]["web2"], web2);
}

#[test]
fn a_key_is_made_once_and_only_for_whom_it_says() {
    let p = Project::new(&[("init.cvl", "")]);
    let create = ["secrets", "key", "create"];
    p.run(&create).fails_with("--admin for yours, or --host");
    p.run(&["secrets", "key", "show", "--admin"])
        .fails_with("key create` makes one");
    p.run(&["secrets", "key", "create", "--admin", "--host"])
        .fails_with("cannot be used with");
    at_terminal(&p, "admin", &create, "\n").fails_with("no key was made");
    let file = p.home("admin").join(".config/caravel/key.txt");
    assert!(!file.exists());

    let run = at_terminal(&p, "admin", &create, "admin\n");
    run.ok()
        .says("for this machine? [admin/host]")
        .says("key.txt (keep it safe)");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let made = fs::read_to_string(&file).unwrap();
    let private = made.lines().last().unwrap();
    let again = p.run(&["secrets", "key", "create", "--admin"]);
    again.ok().says("already there");
    assert_eq!(fs::read_to_string(&file).unwrap(), made);
    let shown = p.run(&["secrets", "key", "show", "--admin", "--output", "json"]);
    let json: serde_json::Value = serde_json::from_str(&shown.ok().output).unwrap();
    assert_eq!(json[0]["owner"], "admin");
    for run in [&run, &again, &shown] {
        assert!(!run.output.contains(private), "{}", run.output);
    }

    // A file elsewhere needs no other choice.
    let other = p.root("other.txt").display().to_string();
    p.run(&["secrets", "key", "create", "--key-file", &other])
        .ok();
    p.run(&["secrets", "key", "show", "--key-file", &other])
        .ok()
        .says("age1");
}
