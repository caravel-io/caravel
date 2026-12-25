//! End-to-end runs of real manifests against a temporary directory.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use caravel::engine::{self, Options};
use caravel::report::{Report, Status};
use tempfile::TempDir;

/// A scratch directory; `ROOT` in a manifest stands for its path.
struct Sandbox(TempDir);

impl Sandbox {
    fn new() -> Self {
        Self(TempDir::new().unwrap())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn run_with(&self, code: &str, check: bool) -> Report {
        let manifest = self.path("test.cvl");
        let code = code.replace("ROOT", self.0.path().to_str().unwrap());
        fs::write(&manifest, code).unwrap();
        engine::apply(&manifest, Options { check, diff: false }).unwrap()
    }

    fn run(&self, code: &str) -> Report {
        self.run_with(code, false)
    }
}

fn error(report: &Report) -> &str {
    assert_eq!(report.status, Status::Failed);
    report.error.as_deref().unwrap()
}

#[test]
fn applies_then_converges() {
    let s = Sandbox::new();
    let code = r#"
        caravel.core.File{path = "ROOT/d", ensure = "directory", mode = "0750"}
        caravel.core.File{path = "ROOT/d/f", content = "hi\n", mode = "0600"}
    "#;
    assert_eq!(s.run(code).summary.changed, 2);
    assert_eq!(fs::read_to_string(s.path("d/f")).unwrap(), "hi\n");
    let mode = fs::metadata(s.path("d/f")).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
    assert_eq!(s.run(code).status, Status::Unchanged);
}

#[test]
fn check_mode_changes_nothing() {
    let s = Sandbox::new();
    fs::write(s.path("old"), "keep").unwrap();
    let report = s.run_with(
        r#"
        caravel.core.File{path = "ROOT/new", content = "x"}
        caravel.core.File{path = "ROOT/old", ensure = "absent"}
        caravel.core.Exec{command = "touch ROOT/ran"}
    "#,
        true,
    );
    assert_eq!(report.status, Status::WouldChange);
    assert_eq!(report.summary.would_change, 3);
    assert!(!s.path("new").exists() && !s.path("ran").exists());
    assert!(s.path("old").exists());
}

#[test]
fn rewriting_keeps_existing_mode() {
    let s = Sandbox::new();
    fs::write(s.path("f"), "old").unwrap();
    fs::set_permissions(s.path("f"), fs::Permissions::from_mode(0o640)).unwrap();
    s.run(r#"caravel.core.File{path = "ROOT/f", content = "new"}"#);
    let mode = fs::metadata(s.path("f")).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o640);
}

#[test]
fn bare_declaration_creates_and_returns_properties() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        local f = caravel.core.File{path = "ROOT/f"}
        assert(f.changed and f.ensure == "present" and f.mode == "0644" and f.content == "")
        assert(f.owner ~= nil and f.no_such_property == nil)
    "#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
}

#[test]
fn source_is_relative_to_the_manifest() {
    let s = Sandbox::new();
    fs::write(s.path("src"), "from source").unwrap();
    s.run(r#"caravel.core.File{path = "ROOT/f", source = "src"}"#);
    assert_eq!(fs::read_to_string(s.path("f")).unwrap(), "from source");
}

#[test]
fn never_writes_through_a_symlink() {
    let s = Sandbox::new();
    fs::write(s.path("target"), "original").unwrap();
    symlink(s.path("target"), s.path("link")).unwrap();
    assert_eq!(
        s.run(r#"caravel.core.File{path = "ROOT/link"}"#).status,
        Status::Unchanged
    );
    let report = s.run(r#"caravel.core.File{path = "ROOT/link", content = "x"}"#);
    assert!(error(&report).contains("symlink"));
    assert_eq!(fs::read_to_string(s.path("target")).unwrap(), "original");
}

#[test]
fn first_failure_stops_the_run_even_inside_pcall() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        pcall(function() caravel.core.Exec{command = "echo boom >&2; exit 3"} end)
        caravel.core.File{path = "ROOT/after"}
    "#,
    );
    assert!(error(&report).contains("boom"));
    assert!(!s.path("after").exists());
    assert_eq!(report.summary.failed, 1);
}

#[test]
fn rejected_declarations_are_reported_as_events() {
    let s = Sandbox::new();
    for code in [
        r#"caravel.core.File{path = "ROOT/f", conten = "typo"}"#,
        r#"caravel.core.File{path = "ROOT/f", mode = 644}"#,
        r#"caravel.core.File{path = "relative"}"#,
        r#"caravel.core.Package{name = "nginx-"}"#,
    ] {
        let report = s.run(code);
        assert_eq!(report.status, Status::Failed, "{code}");
        assert_eq!(report.resources.len(), 1, "{code}");
        assert_eq!(report.resources[0].line, Some(1), "{code}");
    }
}

#[test]
fn strict_about_names_and_duplicates() {
    let s = Sandbox::new();
    let report = s.run(r#"caravel.core.File{path = "ROOT/f", ensure = present}"#);
    assert!(error(&report).contains("undefined variable 'present'"));

    let report = s.run(
        r#"
        caravel.core.File{path = "ROOT/f"}
        caravel.core.File{path = "ROOT//f"}
    "#,
    );
    assert!(error(&report).contains("already declared at line 2"));
}

#[test]
fn exec_guards() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        caravel.core.Exec{command = "touch ROOT/once", creates = "ROOT/once"}
        caravel.core.Exec{command = "touch ROOT/once", creates = "ROOT/once"}
        caravel.core.Exec{command = "false", unless = "true"}
        caravel.core.Exec{command = "false", onlyif = "false"}
    "#,
    );
    assert_eq!(report.summary.changed, 1, "{:?}", report.error);
    assert_eq!(report.summary.unchanged, 3);
}

#[test]
fn report_holds_hashes_not_content() {
    let s = Sandbox::new();
    let report = s.run(r#"caravel.core.File{path = "ROOT/f", content = "hunter2"}"#);
    let out = s.path("report.json");
    report.write(&out).unwrap();
    let text = fs::read_to_string(&out).unwrap();
    assert!(!text.contains("hunter2"));
    assert_eq!(
        fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["resources"][0]["changes"][1]["property"], "content");
    assert!(json["facts"]["os"]["id"].is_string());
}

#[test]
fn only_cvl_manifests() {
    let s = Sandbox::new();
    fs::write(s.path("m.lua"), "").unwrap();
    assert!(engine::apply(&s.path("m.lua"), Options::default()).is_err());
}

/// The AI skill must mention every field every resource accepts.
#[test]
fn skill_documents_every_field() {
    let s = Sandbox::new();
    for resource in ["File", "Package", "Service", "Exec"] {
        let report = s.run(&format!("caravel.core.{resource}{{ zz = 1 }}"));
        let message = error(&report);
        // serde says "expected one of `a`, `b`, `c`" or "expected `a` or `b`".
        let (_, expected) = message.split_once("expected ").expect(message);
        let fields = expected
            .lines()
            .next()
            .unwrap()
            .split('`')
            .skip(1)
            .step_by(2);
        let section = engine::SKILL
            .split_once(&format!("### caravel.core.{resource}\n"))
            .expect(resource)
            .1;
        let section = section.split("\n### ").next().unwrap();
        for field in fields {
            assert!(
                section.contains(field),
                "{resource} {field} is undocumented"
            );
        }
    }
}

#[test]
fn trailing_slash_does_not_follow_a_symlink() {
    let s = Sandbox::new();
    fs::create_dir(s.path("target")).unwrap();
    symlink(s.path("target"), s.path("link")).unwrap();
    let before = fs::metadata(s.path("target")).unwrap().permissions().mode();
    let report =
        s.run(r#"caravel.core.File{path = "ROOT/link/", ensure = "directory", mode = "0700"}"#);
    assert!(error(&report).contains("symlink"));
    let after = fs::metadata(s.path("target")).unwrap().permissions().mode();
    assert_eq!(before, after);
}

#[test]
fn changing_group_drops_setuid() {
    // Needs a second group the test user belongs to.
    let primary = nix::unistd::getgid();
    let Some(other) = nix::unistd::getgroups()
        .unwrap()
        .into_iter()
        .find(|g| *g != primary)
        .and_then(|g| nix::unistd::Group::from_gid(g).ok().flatten())
    else {
        eprintln!("skipped: no second group");
        return;
    };
    let s = Sandbox::new();
    for (name, content) in [("meta", ""), ("rewrite", r#", content = "new""#)] {
        fs::write(s.path(name), "old").unwrap();
        fs::set_permissions(s.path(name), fs::Permissions::from_mode(0o4755)).unwrap();
        let report = s.run(&format!(
            r#"caravel.core.File{{path = "ROOT/{name}", group = "{}"{content}}}"#,
            other.name
        ));
        assert_eq!(report.status, Status::Changed, "{:?}", report.error);
        let mode = fs::metadata(s.path(name)).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o755, "{name}");
    }
}

#[test]
fn new_directory_keeps_inherited_setgid() {
    let s = Sandbox::new();
    fs::create_dir(s.path("p")).unwrap();
    fs::set_permissions(s.path("p"), fs::Permissions::from_mode(0o2775)).unwrap();
    s.run(r#"caravel.core.File{path = "ROOT/p/child", ensure = "directory"}"#);
    let mode = fs::metadata(s.path("p/child"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o2755);
}
