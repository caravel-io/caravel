//! `caravel fmt` on a project, on single files, and as an editor uses it.

mod common;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;

use common::Project;

const CROOKED: &str = "caravel.core.File{ path = '/tmp/x', content = \"a\" }\n";
const STRAIGHT: &str = "caravel.core.File{\n  path    = \"/tmp/x\",\n  content = \"a\",\n}\n";

#[test]
fn a_project_is_formatted() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("init.cvl", CROOKED),
        ("manifests/role/web.cvl", CROOKED),
        ("data/web1.cvl", "return {}\n"),
        ("templates/a.tmpl", "{{ a }}  {{b}}\n"),
    ]);
    let mode = |path: &str| {
        fs::metadata(p.root("repo").join(path))
            .unwrap()
            .permissions()
    };
    let before = mode("init.cvl");
    p.run(&["fmt", "--check"])
        .fails_with("not formatted: init.cvl")
        .says("not formatted: manifests/role/web.cvl")
        .says("2 of 3 files not formatted");
    assert_eq!(p.read("init.cvl"), CROOKED, "--check writes nothing");
    p.run(&["fmt"])
        .ok()
        .says("formatted: init.cvl")
        .says("2 of 3 files changed");
    assert_eq!(p.read("init.cvl"), STRAIGHT);
    assert_eq!(p.read("manifests/role/web.cvl"), STRAIGHT);
    assert_eq!(mode("init.cvl"), before);
    p.run(&["fmt"]).ok().says("0 of 3 files changed");
    p.run(&["fmt", "--check"])
        .ok()
        .says("0 of 3 files not formatted");
}

#[test]
fn a_file_with_a_mistake_stays_and_the_others_do_not() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("a.cvl", "local = {\n"),
        ("b.cvl", CROOKED),
    ]);
    p.run(&["fmt"])
        .fails_with("a.cvl:1:")
        .says("1 of 2 files changed, 1 with mistakes");
    assert_eq!(p.read("a.cvl"), "local = {\n");
    assert_eq!(p.read("b.cvl"), STRAIGHT);
}

#[test]
fn a_named_file_needs_no_project() {
    // With a mistake in `Caravel.toml`, an editor can still format.
    let p = Project::new(&[
        ("Caravel.toml", "nope = 1"),
        ("a.cvl", CROOKED),
        ("b.cvl", CROOKED),
    ]);
    p.run(&["fmt", "a.cvl"]).ok().says("1 of 1 file changed");
    assert_eq!(p.read("a.cvl"), STRAIGHT);
    assert_eq!(p.read("b.cvl"), CROOKED);
    p.run(&["fmt", "gone.cvl"]).fails_with("gone.cvl");
}

#[test]
fn a_link_stays_a_link() {
    let p = Project::new(&[("Caravel.toml", ""), ("a.cvl", CROOKED)]);
    let link = p.root("repo").join("b.cvl");
    std::os::unix::fs::symlink("a.cvl", &link).unwrap();
    p.run(&["fmt", "b.cvl"]).ok();
    assert!(link.is_symlink());
    assert_eq!(p.read("a.cvl"), STRAIGHT);
}

#[test]
fn an_editor_gets_the_code_back() {
    let p = Project::new(&[]);
    let format = |code: &str, args: &[&str]| {
        let mut child = p
            .command_as("admin", &[&["fmt", "-"], args].concat())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(code.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let done = format(CROOKED, &[]);
    assert!(done.status.success());
    assert_eq!(String::from_utf8(done.stdout).unwrap(), STRAIGHT);
    assert!(!format(CROOKED, &["--check"]).status.success());
    assert!(format(STRAIGHT, &["--check"]).status.success());
    let wrong = format("local = 1", &[]);
    assert!(!wrong.status.success() && wrong.stdout.is_empty());
    assert!(
        String::from_utf8(wrong.stderr)
            .unwrap()
            .contains("input:1:")
    );
}

/// What we show others is in the style that we ask of them.
#[test]
fn our_own_code_is_formatted() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![root.join("src/cli/starter/resource.cvl.txt")];
    for folder in ["samples", "tests"] {
        let all = caravel::project::files_below(&root.join(folder)).unwrap();
        files.extend(
            all.into_iter()
                .filter(|f| f.extension().is_some_and(|e| e == "cvl")),
        );
    }
    assert!(files.len() > 10);
    for file in files {
        let code = fs::read_to_string(&file).unwrap();
        assert!(
            caravel::format::format(&code).unwrap() == code,
            "{}: run `caravel fmt` on it",
            file.display()
        );
    }
}
