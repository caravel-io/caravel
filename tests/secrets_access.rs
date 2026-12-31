//! `caravel secrets key`, `global`, `host`, `share`, `rekey` and `status`: who gets access, and who does not.

mod common;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::process::Stdio;

use common::{Project, Run};

const PLAIN: &str = "s3cret-value";

/// One global key and two hosts, each with a secret, and a file for all that are called `web*`.
fn fleet() -> Project {
    let p = Project::new(&[("Caravel.toml", "# The fleet.\n"), ("init.cvl", "")]);
    let admin = p.new_key("admin");
    p.run(&["secrets", "global", "add", "admin", &admin]).ok();
    add_host(&p, "web1").ok();
    add_host(&p, "db1").ok();
    let config =
        p.read("Caravel.toml") + "\n[secrets.files]\n\"data/smtp.cvl\" = [\"web*\"] # all\n";
    p.write("Caravel.toml", &config);
    p.rekey().ok();
    for file in ["web1", "db1", "smtp"] {
        let code = format!("return {{ p = caravel.encrypt(\"{file}-{PLAIN}\") }}");
        p.edit(&format!("data/{file}.cvl"), &code).ok();
    }
    p
}

/// Only in `Caravel.toml`.
fn add_host(p: &Project, name: &str) -> Run {
    let key = p.new_key(name);
    p.run(&["secrets", "host", "add", name, &key])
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

/// The same three steps for everyone: make a key, add it, and apply it.
#[test]
fn nobody_gets_access_before_a_rekey_that_asks() {
    let p = fleet();
    let (web2, grace) = (p.new_key("web2"), p.new_key("grace"));
    let before = state(&p);
    p.run(&["secrets", "host", "add", "web2", &web2])
        .ok()
        .says("added web2 to [secrets.hosts] in Caravel.toml")
        .says("Not applied yet: `caravel secrets rekey` does that");
    p.run(&["secrets", "global", "add", "grace", &grace])
        .ok()
        .says("added grace to [secrets.global] in Caravel.toml")
        .says("Not applied yet");
    assert_eq!(state(&p)[1..], before[1..], "only Caravel.toml changes");
    assert!(!can_read(&p, "web2", "data/smtp.cvl"));
    assert!(!can_read(&p, "grace", "data/smtp.cvl"));
    p.run(&["lint", "."])
        .fails_with("web2 is new in [secrets.hosts], which is not applied yet")
        .fails_with("grace is new in [secrets.global], which is not applied yet");
    p.run_as("grace", &["secrets", "decrypt", "data/smtp.cvl"])
        .fails_with("your key cannot open data/smtp.cvl yet");

    // Without anyone to ask, and after a no, nothing changes.
    let rekey = ["secrets", "rekey"];
    let added = state(&p);
    p.run(&rekey).fails_with("--yes");
    for answer in ["n\n", "\n", "yep\n"] {
        at_terminal(&p, "admin", &rekey, answer).fails_with("nothing changed");
    }
    assert_eq!(state(&p), added);

    let run = at_terminal(&p, "admin", &rekey, "y\n");
    run.ok()
        .says(&format!("web2 is new in [secrets.hosts]: {web2}"))
        .says("+ grace  + web2  (already: admin, web1)")
        .says("applied: ");
    // Whoever will read everything comes first.
    let global =
        format!("grace is new in [secrets.global], and will be able to read everything: {grace}");
    let at = |text: &str| run.output.find(text).unwrap();
    assert!(at(&global) < at("web2 is new"), "{}", run.output);
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
    assert!(!can_read(&p, "web2", "data/web1.cvl"));
    assert!(can_read(&p, "web1", "data/smtp.cvl"));
    for file in ["data/web1.cvl", "data/db1.cvl", "data/smtp.cvl"] {
        assert!(can_read(&p, "grace", file));
    }
    assert_eq!(state(&p)[2..], before[2..], "no value was encrypted again");
    p.run(&["lint", "."]).ok();

    // The comments, and all that was written by hand, are still there.
    let config = p.read("Caravel.toml");
    assert!(config.starts_with("# The fleet.\n"), "{config}");
    assert!(config.contains("[\"web*\"] # all\n"), "{config}");

    // Once more is no change.
    let before = state(&p);
    p.run(&["secrets", "host", "add", "web2", &web2])
        .ok()
        .says("already");
    p.rekey().ok().says("everything is applied already");
    assert_eq!(state(&p), before);
}

/// In a new project, the first one is like all that follow, but can apply it alone.
#[test]
fn the_first_global_key_is_added_like_any_other() {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", "")]);
    let (anne, jack) = (p.new_key("anne"), p.new_key("jack"));
    let rekey = ["secrets", "rekey", "--yes"];
    p.run_as("anne", &rekey)
        .fails_with("no global key in Caravel.toml yet");
    p.write("data/web1.cvl", "return caravel.encrypt(\"x\")\n");
    p.run_as("anne", &["secrets", "encrypt"])
        .fails_with("no global key");
    p.run_as("anne", &["secrets", "global", "add", "anne", &anne])
        .ok();
    p.run_as("anne", &["secrets", "encrypt"])
        .fails_with("run `caravel secrets rekey` first");
    p.run_as("jack", &rekey)
        .fails_with("your key is not in [secrets.global]")
        .fails_with("anne");
    p.run_as("nobody", &rekey).fails_with("no private key");
    p.run_as("anne", &rekey).ok();

    p.run_as("jack", &["secrets", "global", "add", "jack", &jack])
        .ok();
    p.run_as("jack", &rekey)
        .fails_with("this takes a global key that is applied already: anne");
    p.run_as("anne", &rekey).ok();
    // Whoever is new sees once who else can read everything.
    p.run_as("jack", &rekey)
        .ok()
        .says("anne has a global key that you have not confirmed yet");
    p.run_as("jack", &rekey)
        .ok()
        .says("everything is applied already");
}

#[test]
fn files_are_shared_with_hosts_patterns_and_tags() {
    let p = fleet();
    add_host(&p, "web2").ok();
    add_host(&p, "mail1").ok();
    let config = "[tags]\nedge = [\"web*\", \"mail1\"]\nnobody = []\n\n".to_string();
    p.write("Caravel.toml", &(config + &p.read("Caravel.toml")));
    let file = "data/api.cvl";
    let before = state(&p);
    for (reader, says) in [
        ("@egde", "there is no tag \"egde\""),
        ("web7", "web7"),
        ("mail*x*", "mail*x*"),
        ("edge", "a tag begins with @"),
    ] {
        p.run(&["secrets", "share", file, "db1", reader])
            .fails_with(says);
    }
    assert_eq!(state(&p), before);

    p.run(&["secrets", "share", file, "db1", "@edge", "@nobody"])
        .ok()
        .says("shared data/api.cvl with db1, @edge, @nobody")
        .says("Not applied yet");
    p.run(&["secrets", "share", file, "db1"])
        .ok()
        .says("already");
    p.rekey().ok();
    p.edit(file, &format!("return caravel.encrypt(\"{PLAIN}\")"))
        .ok()
        .says("can be read by: admin\n")
        .says("lets these read it too: db1, mail1, web1, web2");
    for who in ["db1", "mail1", "web1", "web2"] {
        assert!(can_read(&p, who, file), "{who}");
    }

    // A tag that gets another host is a change of readers.
    add_host(&p, "app1").ok();
    p.rekey().ok();
    let config = p.read("Caravel.toml");
    p.write("Caravel.toml", &config.replace("\"mail1\"]", "\"app1\"]"));
    p.run(&["lint", "."])
        .fails_with("data/api.cvl has other readers in Caravel.toml (+ app1 - mail1)");
    p.rekey().ok().says("+ app1  - mail1");
    assert!(can_read(&p, "app1", file) && !can_read(&p, "mail1", file));

    p.run(&["secrets", "unshare", file, "web1"])
        .fails_with("not shared with \"web1\"")
        .fails_with("db1, @edge, @nobody");
    p.run(&["secrets", "unshare", file, "@edge", "@nobody"])
        .ok()
        .says("Until then, they can read the file");
    assert!(can_read(&p, "web1", file));
    p.rekey()
        .ok()
        .says("warning: web1 could read the secrets in these files");
    assert!(!can_read(&p, "web1", file) && can_read(&p, "db1", file));
    p.run(&["secrets", "unshare", file, "db1"]).ok();
    assert!(!p.read("Caravel.toml").contains("\"data/api.cvl\" = ["));
    p.rekey().ok();
    assert!(!can_read(&p, "db1", file) && can_read(&p, "admin", file));
    p.run(&["lint", "."]).ok();
}

#[test]
fn every_host_can_read_what_is_common() {
    let p = fleet();
    let code = format!("return caravel.encrypt(\"{PLAIN}\")");
    for file in ["data/common.cvl", "data/common/tls.cvl"] {
        p.edit(file, &code)
            .ok()
            .says("lets these read it too: db1, web1");
    }
    add_host(&p, "web2").ok();
    p.rekey().ok();
    for file in ["data/common.cvl", "data/common/tls.cvl"] {
        assert!(can_read(&p, "web2", file) && can_read(&p, "db1", file));
    }
    let key = p.new_key("common");
    p.run(&["secrets", "host", "add", "common", &key])
        .fails_with("no host can be called common");
    let config = p.read("Caravel.toml");
    let line = format!("[secrets.hosts]\ncommon = \"{key}\"\n");
    p.write("Caravel.toml", &config.replace("[secrets.hosts]\n", &line));
    p.run(&["lint", "."]).fails_with("common");
}

#[test]
fn a_key_can_be_piped_from_another_machine() {
    let p = fleet();
    let key = p.new_key("web2");
    let add = ["secrets", "host", "add", "web2", "-"];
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
    p.rekey().ok();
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
    for group in ["host", "global"] {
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
        "web2\n[secrets.global]\nevil",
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
        " grace",
        "gra\nce",
        "grace\u{202e}",
        "a/b",
        "\"x\"",
        &"x".repeat(65),
    ] {
        let run = p.run(&["secrets", "global", "add", name, &key]);
        run.fails_with("the name for a global key");
    }
    assert!(!p.read("Caravel.toml").contains(&key));

    // One that needs quotes in TOML is fine.
    let grace = p.new_key("grace");
    p.run(&["secrets", "global", "add", "grace@example.org", &grace])
        .ok();
    p.rekey().ok();
    p.run(&["secrets", "global", "remove", "grace@example.org"])
        .ok();
    p.rekey().ok();
    p.run(&["lint", "."]).ok();
}

/// Somebody else's line came in with a merge. `rekey` shows it, also if only the key of a known name differs.
#[test]
fn a_rekey_shows_every_new_key() {
    let p = fleet();
    let evil = p.new_key("evil");
    let clean = p.read("Caravel.toml");
    let line = format!("evil = \"{evil}\"");
    for (config, says) in [
        (
            clean.replace("[secrets.global]\n", &format!("[secrets.global]\n{line}\n")),
            "evil is new in [secrets.global], and will be able to read everything",
        ),
        (
            clean.replace("[secrets.hosts]\n", &format!("[secrets.hosts]\n{line}\n")),
            "evil is new in [secrets.hosts]",
        ),
        (
            clean.replace(&p.new_key("web1"), &evil),
            "web1 is new in [secrets.hosts]",
        ),
    ] {
        assert_ne!(config, clean);
        p.write("Caravel.toml", &config);
        let before = state(&p);
        p.run(&["secrets", "rekey"])
            .fails_with(says)
            .fails_with(&evil);
        assert_eq!(state(&p), before);
        assert!(!can_read(&p, "evil", "data/smtp.cvl"));
    }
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
            "that is the key of admin, in [secrets.global]",
        ),
        (
            "host",
            "web2",
            &web1,
            "that is the key of web1, in [secrets.hosts]",
        ),
        // This would let web1 read everything.
        ("global", "grace", &web1, "that is the key of web1"),
    ] {
        p.run(&["secrets", group, "add", name, key])
            .fails_with(says);
    }
    let new = p.new_key("new");
    p.run(&["secrets", "global", "add", "web1", &new])
        .fails_with("web1 is in [secrets.hosts] already");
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

    let run = p.run(&[&add[..], &["--replace"]].concat());
    run.ok().says("replaced the key of web1");
    p.rekey()
        .ok()
        .says("the old key of web1 is taken out")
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
    let before = state(&p);
    let remove = ["secrets", "host", "remove", "web1"];
    p.run(&["secrets", "host", "remove", "web7"])
        .fails_with("not in [secrets.hosts]");
    assert_eq!(state(&p), before);
    add_host(&p, "web2").ok();
    p.rekey().ok();
    p.run(&remove)
        .ok()
        .says("removed web1 from [secrets.hosts]")
        .says("Until then, web1 can read what it could before");
    assert!(can_read(&p, "web1", "data/smtp.cvl"));
    p.run(&["lint", "."])
        .fails_with("web1 was taken out of Caravel.toml, which is not applied yet");
    p.rekey()
        .ok()
        .says("web1 is taken out")
        .says("warning: web1 could read the secrets in these files")
        .says("  data/smtp.cvl")
        .says("  data/web1.cvl");
    assert!(!can_read(&p, "web1", "data/smtp.cvl"));
    assert!(!can_read(&p, "web1", "data/web1.cvl"));
    assert!(can_read(&p, "web2", "data/smtp.cvl"));
    let lock = p.read("secrets.lock");
    assert!(!lock.contains("web1 ="), "{lock}");
    // Its own file stays, for the global keys.
    assert!(can_read(&p, "admin", "data/web1.cvl"));
    p.run(&["lint", "."]).ok();

    // A list that names the host comes first.
    p.run(&["secrets", "share", "data/smtp.cvl", "web2"]).ok();
    p.run(&["secrets", "unshare", "data/smtp.cvl", "web*"]).ok();
    let config = p.read("Caravel.toml");
    p.run(&["secrets", "host", "remove", "web2"])
        .fails_with("[secrets.files] in Caravel.toml names web2, for data/smtp.cvl")
        .fails_with("caravel secrets unshare data/smtp.cvl 'web2'");
    assert_eq!(p.read("Caravel.toml"), config);
    // So does a pattern that would fit nobody.
    p.run(&["secrets", "share", "data/smtp.cvl", "web*"]).ok();
    p.run(&["secrets", "unshare", "data/smtp.cvl", "web2"]).ok();
    p.run(&["secrets", "host", "remove", "web2"])
        .fails_with("names web*, for data/smtp.cvl, and that would be nobody without web2");
}

#[test]
fn global_keys_come_and_go_but_never_the_last_one() {
    let p = fleet();
    let before = state(&p);
    p.run(&["secrets", "global", "remove", "admin"])
        .fails_with("admin is the only one");
    assert_eq!(state(&p), before);

    let grace = p.new_key("grace");
    p.run(&["secrets", "global", "add", "grace", &grace]).ok();
    p.rekey().ok();
    // Removing yourself is possible, but not without being told.
    p.run(&["secrets", "global", "remove", "admin"]).ok();
    p.rekey()
        .ok()
        .says("the key that you use here is not a global one after this")
        .says("  data/db1.cvl");
    assert!(!can_read(&p, "admin", "data/web1.cvl"));
    assert!(can_read(&p, "grace", "data/web1.cvl"));
    assert!(can_read(&p, "web1", "data/web1.cvl"));

    // Whoever has none any more cannot come back alone.
    let own = p.new_key("admin");
    p.run(&["secrets", "global", "add", "admin", &own]).ok();
    p.rekey()
        .fails_with("this takes a global key that is applied already: grace");
    assert!(!can_read(&p, "admin", "data/web1.cvl"));

    // Removing somebody else needs no such warning.
    let rekey = ["secrets", "rekey", "--yes"];
    p.run_as("grace", &rekey).ok();
    p.run(&["secrets", "global", "remove", "admin"]).ok();
    let run = p.run_as("grace", &rekey);
    assert!(!run.ok().output.contains("the key that you use here"));
}

/// Access is only given by those who have it, whatever they can write.
#[test]
fn without_a_global_key_nothing_is_applied() {
    let p = fleet();
    add_host(&p, "web2").ok();
    let before = state(&p);
    let rekey = ["secrets", "rekey", "--yes"];
    p.run_as("nobody", &rekey).fails_with("no private key");
    p.run_as("db1", &rekey)
        .fails_with("this takes a global key that is applied already: admin");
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
    add_host(&p, "web2").ok();
    p.rekey().ok();
    // Every file that `web1` could read is encrypted again.
    p.run(&["secrets", "host", "remove", "web1"]).ok();
    let before = state(&p);

    // One value that cannot be opened, before anything is written.
    let other = p.read("data/db1.cvl");
    p.write("data/web1.cvl", &other);
    p.rekey().fails_with("data/web1.cvl");
    p.write("data/web1.cvl", &before[2]);
    assert_eq!(state(&p), before);

    // A folder that cannot be written, after others were.
    let sealed = fs::read(p.root("repo").join(file)).unwrap();
    let folder = p.root("repo/data/web1");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let run = p.rekey();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    run.fails_with("x.age");
    assert_eq!(state(&p), before);
    assert_eq!(fs::read(p.root("repo").join(file)).unwrap(), sealed);
    p.rekey().ok();
    p.run(&["lint", "."]).ok();
}

/// Someone saves `Caravel.toml` while the question waits for its answer.
#[test]
fn a_change_during_the_question_is_not_overwritten() {
    let p = fleet();
    let key = p.new_key("web2");
    let pty = nix::pty::openpty(None, None).unwrap();
    p.run(&["secrets", "host", "add", "web2", &key]).ok();
    let mut command = p.command_as("admin", &["secrets", "rekey"]);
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
    p.run(&["secrets", "edit", "data/smtp.cvl"])
}

#[test]
fn a_host_that_was_removed_during_an_edit_stays_out() {
    let p = fleet();
    add_host(&p, "web2").ok();
    p.rekey().ok();
    assert!(can_read(&p, "web1", "data/smtp.cvl"));
    let caravel = env!("CARGO_BIN_EXE_caravel");
    edit_during(
        &p,
        &format!("{caravel} secrets host remove web1\n{caravel} secrets rekey --yes"),
    )
    .ok();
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
        "# Top.\nmanifest = \"init.cvl\"\n\n[secrets.global] # people\nanne = \"{anne}\" # me\n\n\
         # Machines.\n[secrets.hosts]\n# The old one,\nweb1 = \"{web1}\" # in the cellar\n# and the new.\n\
         \"web2\" = '{web2}'\n\n[secrets.files] # by hand\n# End.\n"
    );
    let inline = format!(
        "[secrets]\nglobal = {{ anne = \"{anne}\" }} # me\nhosts = {{ web1 = \"{web1}\", web2 = \"{web2}\" }}\n# End.\n"
    );
    let dotted = format!(
        "secrets.global.anne = \"{anne}\"\nsecrets.hosts.web1 = \"{web1}\"\nsecrets.hosts.web2 = \"{web2}\"\n# End.\n"
    );
    let nested = format!("secrets = {{ global = {{ anne = \"{anne}\" }} }}\n# End.\n");
    let bare = "# Only a comment".to_string();
    for text in [&table, &inline, &dotted, &nested, &bare] {
        p.write("Caravel.toml", text);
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
        p.run(&["secrets", "host", "add", "web1", web1])
            .fails_with("Caravel.toml");
        assert_eq!(p.read("Caravel.toml"), broken);
    }
}

#[test]
fn status_tells_what_is_not_applied() {
    let p = fleet();
    p.run_as("nobody", &["secrets", "status"])
        .ok()
        .says("global: admin\nhosts:  db1, web1\n")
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
        .says("data/smtp.cvl  admin, web2  (not applied yet: + web2 - web1)")
        .says("run `caravel secrets rekey`")
        .says("(deleted, but still has a key)")
        .says("data/old.cvl   admin");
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
