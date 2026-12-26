//! The command tree, run as a user would.

use std::fs;
use std::process::{Command, Output};

use tempfile::TempDir;

fn caravel(dir: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(args)
        .current_dir(dir.path())
        .env_remove("CARAVEL_FACTS_DIR")
        .env_remove("CARAVEL_OUTPUT")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn facts_all_one_and_custom() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("facts.d")).unwrap();
    fs::write(dir.path().join("facts.d/role.yaml"), "pp_role: web\n").unwrap();
    let with = |args: &[&str]| {
        let mut all = vec!["facts", "--facts-dir", "facts.d"];
        all.extend(args);
        caravel(&dir, &all)
    };
    assert_eq!(stdout(&with(&["pp_role"])), "web\n");
    assert_eq!(stdout(&with(&["pp_role", "--output", "json"])), "\"web\"\n");
    let all = stdout(&with(&[]));
    assert!(
        all.contains("os:\n") && all.contains("pp_role: web\n"),
        "{all}"
    );
    assert!(!with(&["no_such_fact"]).status.success());
}

#[test]
fn a_missing_fact_is_explained_by_a_skipped_file() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("facts.d")).unwrap();
    fs::write(dir.path().join("facts.d/role.yaml"), "role: [\n").unwrap();
    let errors = |name| {
        let out = caravel(&dir, &["facts", name, "--facts-dir", "facts.d"]);
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let missing = errors("role");
    assert!(
        missing.contains("facts.d/role.yaml") && missing.contains("no fact named \"role\""),
        "{missing}"
    );
    // A fact that was found needs no such explanation.
    assert!(!errors("os.id").contains("role.yaml"));
}

#[test]
fn facts_from_several_directories() {
    let dir = TempDir::new().unwrap();
    for (name, text) in [("one", "role: web\nsite: oslo\n"), ("two", "role: db\n")] {
        fs::create_dir(dir.path().join(name)).unwrap();
        fs::write(dir.path().join(name).join("a.yaml"), text).unwrap();
    }
    for args in [
        &["--facts-dir", "one", "--facts-dir", "two"][..],
        &["--facts-dir", "one:two"],
    ] {
        let fact = |name| stdout(&caravel(&dir, &[&["facts", name], args].concat()));
        assert_eq!(fact("role"), "db\n");
        assert_eq!(fact("site"), "oslo\n");
    }
}

#[test]
fn facts_help_explains_custom_facts() {
    let dir = TempDir::new().unwrap();
    let help = stdout(&caravel(&dir, &["facts", "--help"]));
    assert!(help.contains("CUSTOM FACTS") && help.contains("/etc/caravel/facts.d"));
}

#[test]
fn init_then_validate() {
    let dir = TempDir::new().unwrap();
    stdout(&caravel(&dir, &["project", "init", "new"]));
    assert!(dir.path().join("new/data/common.cvl").is_file());
    stdout(&caravel(&dir, &["project", "validate", "new"]));
    // A second init must not overwrite anything.
    assert!(!caravel(&dir, &["project", "init", "new"]).status.success());
}

#[test]
fn validate_finds_mistakes_without_applying() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("made");
    let good = format!("caravel.core.File{{ path = {target:?} }}");
    fs::write(dir.path().join("init.cvl"), &good).unwrap();
    stdout(&caravel(&dir, &["project", "validate", "."]));
    assert!(!target.exists());

    // A syntax error in a file nothing requires is still found.
    fs::write(dir.path().join("unused.cvl"), "local = 1").unwrap();
    assert!(
        !caravel(&dir, &["project", "validate", "."])
            .status
            .success()
    );
    fs::remove_file(dir.path().join("unused.cvl")).unwrap();

    fs::write(dir.path().join("init.cvl"), "caravel.core.File{ pth = 1 }").unwrap();
    assert!(
        !caravel(&dir, &["project", "validate", "."])
            .status
            .success()
    );
}

/// Nobody reads the output: `caravel ... | head`, once `head` has gone.
#[test]
fn closed_output_does_not_end_a_run() {
    let dir = TempDir::new().unwrap();
    let last = dir.path().join("last");
    let code = format!(
        "print('x')\ncaravel.core.Exec{{ command = 'true' }}\n\
         caravel.core.File{{ path = {last:?}, content = 'x\\n' }}"
    );
    fs::write(dir.path().join("site.cvl"), code).unwrap();
    let apply = ["apply", "site.cvl", "--diff", "--report", "r.json"];
    for args in [&apply[..], &["facts"], &["editor", "types"], &["nonsense"]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let status = Command::new(env!("CARGO_BIN_EXE_caravel"))
            .args(args)
            .current_dir(dir.path())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .status()
            .unwrap();
        // A panic exits with 101.
        let expected = if args == ["nonsense"] { 2 } else { 0 };
        assert_eq!(status.code(), Some(expected), "{args:?}");
    }
    assert!(last.exists() && dir.path().join("r.json").exists());
}
