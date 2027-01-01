//! End-to-end runs of real manifests against a temporary directory.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use caravel::engine::{self, Options, Purpose};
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
        let options = Options {
            purpose: Purpose::of(check),
            ..Options::default()
        };
        caravel::output::silence();
        engine::apply(&manifest, options).unwrap()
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
        assert(f.owner ~= nil and f.target == nil)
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
fn declaring_again_runs_again() {
    let s = Sandbox::new();
    let report = s.run(r#"caravel.core.File{path = "ROOT/f", ensure = present}"#);
    assert!(error(&report).contains("undefined variable 'present'"));

    let same = r#"
        caravel.core.File{path = "ROOT/f"}
        caravel.core.File{path = "ROOT//f"}
    "#;
    let report = s.run(same);
    assert_eq!((report.summary.changed, report.summary.unchanged), (1, 1));

    // From top to bottom, so the last one wins, and that is so in every run.
    let different = r#"
        local a = caravel.core.File{path = "ROOT/f", content = "a"}
        caravel.core.File{path = "ROOT/seen", content = a.content}
        local b = caravel.core.File{path = "ROOT/f", content = "b"}
        assert(a.content == "a" and b.content == "b")
    "#;
    for changed in [3, 2] {
        assert_eq!(s.run(different).summary.changed, changed);
        assert_eq!(fs::read_to_string(s.path("f")).unwrap(), "b");
        assert_eq!(fs::read_to_string(s.path("seen")).unwrap(), "a");
    }

    // Only the `on_change` of the one that changed runs.
    let report = s.run(
        r#"
        local function note(name) return function() caravel.core.File{path = "ROOT/" .. name} end end
        caravel.core.File{path = "ROOT/f", content = "c", on_change = note("first")}
        caravel.core.File{path = "ROOT/f", content = "c", on_change = note("second")}
    "#,
    );
    assert_eq!(report.error, None);
    assert!(s.path("first").exists() && !s.path("second").exists());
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
    // `id -G` rather than getgroups(), which nix does not offer on macOS.
    let ids = std::process::Command::new("id").arg("-G").output().unwrap();
    let Some(other) = String::from_utf8_lossy(&ids.stdout)
        .split_whitespace()
        .filter_map(|id| id.parse().ok())
        .map(nix::unistd::Gid::from_raw)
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

// Elsewhere a new directory takes the parent's group without the setgid bit.
#[cfg(target_os = "linux")]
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

#[test]
fn links() {
    let s = Sandbox::new();
    let code = |target: &str| {
        format!(r#"caravel.core.File{{path = "ROOT/l", ensure = "link", target = "{target}"}}"#)
    };
    assert_eq!(s.run(&code("one")).status, Status::Changed);
    assert_eq!(s.run(&code("one")).status, Status::Unchanged);
    assert_eq!(s.run(&code("two")).status, Status::Changed);
    assert_eq!(fs::read_link(s.path("l")).unwrap(), PathBuf::from("two"));

    fs::write(s.path("plain"), "keep").unwrap();
    let report = s.run(r#"caravel.core.File{path = "ROOT/plain", ensure = "link", target = "x"}"#);
    assert!(error(&report).contains("remove it first"));
    let report = s.run(r#"caravel.core.File{path = "ROOT/l"}"#);
    assert!(error(&report).contains("missing target"));
}

#[test]
fn validate_guards_the_replacement() {
    let s = Sandbox::new();
    fs::write(s.path("f"), "good").unwrap();
    let report = s.run(
        r#"caravel.core.File{path = "ROOT/f", content = "bad", validate = "grep -q good %s"}"#,
    );
    assert!(error(&report).contains("validation failed"));
    assert_eq!(fs::read_to_string(s.path("f")).unwrap(), "good");
    assert_eq!(
        fs::read_dir(s.0.path()).unwrap().count(),
        2,
        "no temp file left"
    );

    let report = s.run(
        r#"caravel.core.File{path = "ROOT/f", content = "very good", validate = "grep -q good %s"}"#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
}

#[test]
fn sensitive_and_replace() {
    let s = Sandbox::new();
    let report =
        s.run(r#"caravel.core.File{path = "ROOT/f", content = "hunter2", sensitive = true}"#);
    let json = serde_json::to_string(&report.resources).unwrap();
    assert!(json.contains("(sensitive)") && !json.contains(&engine_hash("hunter2")));

    let report = s.run(r#"caravel.core.File{path = "ROOT/f", content = "new", replace = false}"#);
    assert_eq!(report.status, Status::Unchanged);
    assert_eq!(fs::read_to_string(s.path("f")).unwrap(), "hunter2");
}

/// Real downloads are in `tests/distro/archives.sh`.
#[test]
fn an_address_is_only_downloaded_when_needed() {
    let s = Sandbox::new();
    fs::write(s.path("f"), "right").unwrap();
    let file = |more: &str| {
        let url = "https://ann:pass@localhost:1/x";
        format!(r#"caravel.core.File{{path = "ROOT/f", source = "{url}", {more}}}"#)
    };
    // Nothing listens there, so these would fail if they tried.
    let right = format!("sha256 = '{}'", engine_hash("right").to_uppercase());
    assert_eq!(s.run(&file(&right)).status, Status::Unchanged);
    assert_eq!(s.run(&file("replace = false")).status, Status::Unchanged);

    let new = |more: &str| {
        let report = s.run_with(&file(more), true);
        assert_eq!(report.status, Status::WouldChange, "{:?}", report.error);
        let change = &report.resources[0].changes[0];
        assert_eq!(change.property, "content");
        change.new.as_str().unwrap().to_string()
    };
    let wrong = engine_hash("wrong");
    assert_eq!(new(&format!("sha256 = '{wrong}'")), wrong);
    assert_eq!(new(""), "https://localhost:1/x");
    assert_eq!(new("sensitive = true"), "(sensitive)");
    assert_eq!(fs::read_to_string(s.path("f")).unwrap(), "right");
}

#[test]
fn unsuitable_addresses_are_rejected() {
    let s = Sandbox::new();
    let sha = "a".repeat(64);
    for (parameters, message) in [
        ("source = 'http://example.org/x'", "set sha256"),
        ("source = 'ftp://example.org/x'", "https://"),
        ("source = 'https://example.org/x.age'", "decrypted"),
        ("source = 'https://example.org/x', sha256 = 'abc'", "64"),
        (
            "source = 'https://example.org/x', ensure = 'directory'",
            "single file",
        ),
        (
            "source = 'https://example.org/x', ensure = 'absent'",
            "only valid",
        ),
        (
            "source = 'https://example.org/x', content = 'x'",
            "only one of",
        ),
        (
            &format!("source = 'files/x', sha256 = '{sha}'"),
            "an address",
        ),
    ] {
        let report = s.run(&format!(
            "caravel.core.File{{path = 'ROOT/f', {parameters}}}"
        ));
        assert!(error(&report).contains(message), "{parameters}: {report:?}");
    }
}

fn engine_hash(text: &str) -> String {
    caravel::resource::common::sha256_hex(text.as_bytes())
}

#[test]
fn rewrite_keeps_extended_attributes() {
    let s = Sandbox::new();
    fs::write(s.path("f"), "old").unwrap();
    if xattr::set(s.path("f"), "user.caravel", b"kept").is_err() {
        eprintln!("skipped: no user xattrs here");
        return;
    }
    s.run(r#"caravel.core.File{path = "ROOT/f", content = "new"}"#);
    let value = xattr::get(s.path("f"), "user.caravel").unwrap();
    assert_eq!(value.as_deref(), Some(&b"kept"[..]));
}

/// Check mode tolerates something missing only if an earlier step would change.
#[test]
fn check_mode_matches_apply() {
    let s = Sandbox::new();
    fs::create_dir(s.path("full")).unwrap();
    fs::write(s.path("full/x"), "").unwrap();
    for code in [
        r#"caravel.core.File{path = "ROOT/missing/f"}"#,
        r#"caravel.core.File{path = "ROOT/f", source = "ROOT/nope"}"#,
        r#"caravel.core.File{path = "ROOT/full", ensure = "absent"}"#,
        r#"caravel.core.File{path = "ROOT/f", owner = "no-such-user"}"#,
        r#"caravel.core.Exec{command = "true", cwd = "ROOT/missing"}"#,
    ] {
        assert_eq!(s.run_with(code, true).status, Status::Failed, "{code}");
        let after_a_change = format!("caravel.core.File{{path = \"ROOT/earlier\"}}\n{code}");
        let report = s.run_with(&after_a_change, true);
        assert_eq!(
            report.status,
            Status::WouldChange,
            "{code}: {:?}",
            report.error
        );
    }
}

#[test]
fn handles_and_facts_reject_typos() {
    let s = Sandbox::new();
    let report = s.run(r#"local f = caravel.core.File{path = "ROOT/f"}; print(f.chagned)"#);
    assert!(error(&report).contains("File has no 'chagned'"));
    let report = s.run("print(facts.os.idd)");
    assert!(error(&report).contains("facts.os has no 'idd'"));
    let report = s.run("assert(facts.network.interfaces.nope0 == nil)");
    assert_eq!(report.status, Status::Unchanged, "{:?}", report.error);
    // Machines differ in what they can report; a missing section says why.
    if report.facts.hardware.is_none() {
        assert!(report.fact_warnings.iter().any(|w| w.fact == "hardware"));
        let report = s.run("print(facts.hardware.product)");
        assert!(error(&report).contains("facts.hardware is not available on this system: "));
    }
}

#[test]
fn custom_facts() {
    let s = Sandbox::new();
    let dir = s.path("facts.d");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.yaml"), "pp_role: web\napp: { port: 80 }\n").unwrap();
    fs::write(dir.join("b.yaml"), "os: mine\nignored: true\n").unwrap();
    fs::write(
        s.path("test.cvl"),
        r#"
        assert(facts.pp_role == "web" and facts.app.port == 80)
        assert(facts.app.host == nil and facts.nope == nil and facts.ignored == nil)
        assert(facts.os.family ~= nil)
        "#,
    )
    .unwrap();
    let options = Options {
        facts_dirs: vec![dir],
        ..Options::default()
    };
    caravel::output::silence();
    let report = engine::apply(&s.path("test.cvl"), options).unwrap();
    assert_eq!(report.status, Status::Unchanged, "{:?}", report.error);
    assert_eq!(report.facts.custom["pp_role"], "web");
    let warning = report
        .fact_warnings
        .iter()
        .find(|w| w.fact.ends_with("b.yaml"));
    assert!(warning.unwrap().message.contains("built-in fact 'os'"));
}

#[test]
fn exec_options() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        local r = caravel.core.Exec{command = "echo $WHO; pwd; exit 3",
                                    environment = {WHO = "me"}, returns = {0, 3}}
        assert(r.exit_code == 3 and r.stdout == "me\n/\n", r.stdout)
        caravel.core.Exec{command = "test -e ROOT/flag || { touch ROOT/flag; false; }", tries = 2}
    "#,
    );
    assert_eq!(report.summary.changed, 2, "{:?}", report.error);
}

#[test]
fn exec_never_hangs() {
    let s = Sandbox::new();
    let start = std::time::Instant::now();
    let report = s.run(r#"caravel.core.Exec{command = "sleep 20 & echo started"}"#);
    assert_eq!(report.status, Status::Changed);
    for code in [
        r#"caravel.core.Exec{command = "sleep 20", timeout = 1}"#,
        r#"caravel.core.Exec{command = "true", unless = "sleep 20", timeout = 1}"#,
    ] {
        assert!(error(&s.run(code)).contains("timed out"), "{code}");
    }
    assert!(start.elapsed().as_secs() < 10);
}

#[test]
fn exec_broken_guard() {
    let s = Sandbox::new();
    let code = r#"caravel.core.Exec{command = "true", onlyif = "no-such-tool-xyz"}"#;
    assert!(error(&s.run(code)).contains("could not run"));
    assert_eq!(s.run_with(code, true).status, Status::WouldChange);
}

#[test]
fn exec_sensitive_stays_out_of_the_report() {
    let s = Sandbox::new();
    for code in [
        r#"caravel.core.Exec{command = "echo s3cret >&2; false", sensitive = true}"#,
        r#"caravel.core.Exec{command = "true", unless = "s3cret", sensitive = true}"#,
        r#"caravel.core.Exec{command = "s3cret", sensitive = true, timeout = "s3cret"}"#,
    ] {
        let report = s.run(code);
        assert_eq!(report.status, Status::Failed);
        let json = serde_json::to_string(&(&report.error, &report.resources)).unwrap();
        assert!(!json.contains("s3cret"), "{json}");
    }
}

#[test]
fn sigterm_stops_commands_and_writes_a_report() {
    let s = Sandbox::new();
    let manifest = s.path("m.cvl");
    let started = s.path("started");
    fs::write(
        &manifest,
        format!(
            r#"caravel.core.Exec{{command = "touch {}; sleep 30"}}"#,
            started.display()
        ),
    )
    .unwrap();
    let report = s.path("r.json");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
        .arg("apply")
        .arg(&manifest)
        .arg("--report")
        .arg(&report)
        .env("XDG_STATE_HOME", s.path("state"))
        // Captured, so the expected failure does not look like one in the test output.
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    while !started.exists() {
        assert!(child.try_wait().unwrap().is_none());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        !output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = fs::read_to_string(&report).unwrap();
    assert!(text.contains("interrupted"), "{text}");
}

#[test]
fn package_parameters() {
    let s = Sandbox::new();
    for (code, why) in [
        ("{}", "name"),
        ("{name = {}}", "name"),
        ("{name = {'a'}, version = '1'}", "version"),
        ("{name = 'a', ensure = 'latest', version = '1'}", "version"),
        ("{name = 'a', version = '1-'}", "version"),
    ] {
        let report = s.run_with(&format!("caravel.core.Package{code}"), true);
        let message = error(&report);
        println!("{code}: {message}");
        assert!(message.contains(why), "{code}: {message}");
    }
}

#[test]
fn on_change_runs_once_at_the_end() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        local log = function() caravel.core.Exec{command = "echo hook >> ROOT/log"} end
        caravel.core.File{path = "ROOT/a", on_change = log}
        caravel.core.File{path = "ROOT/b", on_change = {log}}
        caravel.core.Exec{command = "echo body >> ROOT/log"}
    "#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert_eq!(fs::read_to_string(s.path("log")).unwrap(), "body\nhook\n");

    // Nothing changed, nothing queued.
    let report =
        s.run(r#"caravel.core.File{path = "ROOT/a", on_change = function() error("no") end}"#);
    assert_eq!(report.status, Status::Unchanged, "{:?}", report.error);
}

#[test]
fn on_change_is_not_run_after_a_failure() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        caravel.core.File{path = "ROOT/a", on_change = function() caravel.core.File{path = "ROOT/hook"} end}
        caravel.core.Exec{command = "false"}
    "#,
    );
    assert_eq!(report.status, Status::Failed);
    assert_eq!(report.summary.skipped, 1);
    assert_eq!(report.resources.last().unwrap().kind, "Callback");
    assert!(!s.path("hook").exists());
}

#[test]
fn on_change_and_reload_lists_reject_handles() {
    let s = Sandbox::new();
    let report = s.run(
        r#"local f = caravel.core.File{path = "ROOT/a"}
           caravel.core.File{path = "ROOT/b", on_change = f}"#,
    );
    assert!(error(&report).contains("on_change takes a function"));
    let report = s.run(
        r#"local f = caravel.core.File{path = "ROOT/a"}
           caravel.core.Service{name = "x", reload_if = {f}}"#,
    );
    assert!(
        error(&report).contains("use `handle.changed`"),
        "{:?}",
        report.error
    );
}

#[test]
fn an_error_in_a_callback_fails_the_run() {
    let s = Sandbox::new();
    let report =
        s.run(r#"caravel.core.File{path = "ROOT/a", on_change = function() error("boom") end}"#);
    assert!(error(&report).contains("boom"));
}

/// Becoming someone else needs root; see `tests/distro/exec.sh` for that.
#[test]
fn a_command_can_name_its_user() {
    let s = Sandbox::new();
    let me = nix::unistd::User::from_uid(nix::unistd::Uid::effective())
        .unwrap()
        .unwrap();
    let code = r#"
        caravel.core.Exec{command = "echo $USER > ROOT/who", user = "ME", onlyif = "test $USER = ME"}
    "#;
    assert_eq!(s.run(&code.replace("ME", &me.name)).summary.changed, 1);
    assert_eq!(fs::read_to_string(s.path("who")).unwrap().trim(), me.name);

    let missing = r#"caravel.core.Exec{command = "true", user = "no-such-user"}"#;
    assert!(error(&s.run(missing)).contains("\"no-such-user\" does not exist"));
    if !me.uid.is_root() {
        let root = r#"caravel.core.Exec{command = "true", user = "root"}"#;
        assert!(error(&s.run(root)).contains("only root"));
    }
}

#[test]
fn a_manual_exec_runs_only_when_called() {
    let s = Sandbox::new();
    let code = r#"
        local build = caravel.core.Exec{command = "echo built >> ROOT/log; echo out", on_demand = true}
        assert(not build.changed and build.stdout == nil)
        caravel.core.File{path = "ROOT/a", content = "a", on_change = build.run}
        caravel.core.File{path = "ROOT/b", content = "b", on_change = build.run}
    "#;
    // Would change: both files and the command they trigger.
    assert_eq!(s.run_with(code, true).summary.would_change, 3);
    assert!(!s.path("log").exists());
    assert_eq!(s.run(code).summary.changed, 3);
    assert_eq!(fs::read_to_string(s.path("log")).unwrap(), "built\n");
    // Nothing changed, so it does not run again.
    assert_eq!(s.run(code).status, Status::Unchanged);

    // Called directly it runs each time, and the handle shows the result.
    let report = s.run(
        r#"
        local n = caravel.core.Exec{command = "echo x >> ROOT/n; wc -l < ROOT/n", on_demand = true}
        n.run()
        assert(n.changed and n.exit_code == 0 and tonumber(n.stdout) == 1)
        n.run()
        assert(tonumber(n.stdout) == 2)
        -- An Exec that is not on demand can be run again too.
        local m = caravel.core.Exec{command = "echo x >> ROOT/n; wc -l < ROOT/n"}
        assert(tonumber(m.stdout) == 3)
        m.run()
        assert(tonumber(m.stdout) == 4 and tonumber(n.stdout) == 2)
    "#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
}

#[test]
fn running_an_exec_respects_its_guards_and_failures() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        local once = caravel.core.Exec{command = "touch ROOT/once", creates = "ROOT/once", on_demand = true}
        once.run()
        once.run()
        caravel.core.File{path = "ROOT/f", on_change = once.run}
    "#,
    );
    assert_eq!((report.summary.changed, report.summary.unchanged), (2, 3));

    let failing = r#"
        local bad = caravel.core.Exec{name = "bad", command = "exit 4", on_demand = true}
        caravel.core.File{path = "ROOT/g", on_change = bad.run}
        caravel.core.File{path = "ROOT/h", on_change = function() caravel.core.File{path = "ROOT/no"} end}
    "#;
    assert!(error(&s.run(failing)).contains("exit status: 4"));
    assert!(!s.path("no").exists());
    // After a failure, a queued command is reported as not run.
    let report = s.run(
        r#"
        local later = caravel.core.Exec{name = "later", command = "touch ROOT/later", on_demand = true}
        caravel.core.File{path = "ROOT/i", on_change = later.run}
        caravel.core.Exec{command = "false"}
    "#,
    );
    let last = report.resources.last().unwrap();
    assert_eq!((last.kind.as_str(), last.name.as_str()), ("Exec", "later"));
    assert_eq!(last.status, Status::Skipped);
    assert!(!s.path("later").exists());
}

/// A service restarted for its configuration must restart again after the build that the
/// other file triggers, or it would keep running the old one.
#[test]
fn callbacks_queued_by_callbacks_run_after_them() {
    let s = Sandbox::new();
    let code = r#"
        local exec = function(name, next)
            return caravel.core.Exec{command = "echo " .. name .. " >> ROOT/log", on_demand = true, on_change = next}
        end
        local restart = exec("restart")
        local build = exec("build", restart.run)
        caravel.core.File{path = "ROOT/conf", on_change = restart.run}
        caravel.core.File{path = "ROOT/source", on_change = build.run}
        caravel.core.File{path = "ROOT/conf2", on_change = restart.run}
    "#;
    s.run(code);
    let log = fs::read_to_string(s.path("log")).unwrap();
    assert_eq!(log, "restart\nbuild\nrestart\n");
}

#[test]
fn callbacks_that_queue_each_other_end() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        local a, b
        a = caravel.core.Exec{command = "echo a >> ROOT/log", on_demand = true, on_change = function() b.run() end}
        b = caravel.core.Exec{command = "echo b >> ROOT/log", on_demand = true, on_change = a.run}
        caravel.core.File{path = "ROOT/f", on_change = a.run}
    "#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert_eq!(fs::read_to_string(s.path("log")).unwrap(), "a\nb\n");
}

fn mode_of(path: PathBuf) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn copies_a_folder() {
    let s = Sandbox::new();
    fs::create_dir_all(s.path("src/sub/empty")).unwrap();
    fs::write(s.path("src/a"), "a").unwrap();
    fs::write(s.path("src/sub/b"), "b").unwrap();
    symlink("sub/b", s.path("src/link")).unwrap();
    let code = r#"caravel.core.File{
        path = "ROOT/out", ensure = "directory", source = "src", mode = "0640",
    }"#;

    let report = s.run_with(code, true);
    assert_eq!(report.status, Status::WouldChange, "{:?}", report.error);
    assert!(!s.path("out").exists());

    let report = s.run(code);
    assert_eq!(report.summary.changed, 1, "{:?}", report.error);
    let items: Vec<_> = (report.resources[0].changes.iter())
        .filter(|c| c.property == "ensure")
        .map(|c| c.item.as_deref().unwrap_or("-"))
        .collect();
    assert_eq!(items, ["-", "a", "link", "sub", "sub/b", "sub/empty"]);
    assert_eq!(fs::read_to_string(s.path("out/link")).unwrap(), "b");
    assert!(s.path("out/sub/empty").is_dir());
    assert_eq!(
        fs::read_link(s.path("out/link")).unwrap(),
        PathBuf::from("sub/b")
    );
    assert_eq!(mode_of(s.path("out/sub/b")), 0o640);
    assert_eq!(mode_of(s.path("out/sub")), 0o750);
    assert_eq!(mode_of(s.path("out")), 0o750);
    assert_eq!(s.run(code).status, Status::Unchanged);

    // Only what differs is changed, and other files are left alone.
    fs::write(s.path("src/a"), "new").unwrap();
    fs::write(s.path("out/other"), "mine").unwrap();
    let report = s.run(code);
    let changes = &report.resources[0].changes;
    assert_eq!(changes.len(), 1);
    assert_eq!(
        (&*changes[0].property, changes[0].item.as_deref()),
        ("content", Some("a"))
    );
    assert_eq!(fs::read_to_string(s.path("out/other")).unwrap(), "mine");
}

#[test]
fn purge_deletes_what_the_source_does_not_have() {
    let s = Sandbox::new();
    fs::create_dir_all(s.path("src/sub")).unwrap();
    fs::write(s.path("src/sub/keep"), "").unwrap();
    fs::create_dir_all(s.path("out/sub/old/deep")).unwrap();
    fs::create_dir_all(s.path("precious")).unwrap();
    fs::write(s.path("precious/file"), "").unwrap();
    fs::write(s.path("out/sub/old/deep/f"), "").unwrap();
    fs::write(s.path("out/stale"), "").unwrap();
    symlink(s.path("precious"), s.path("out/link")).unwrap();
    let code = r#"caravel.core.File{
        path = "ROOT/out", ensure = "directory", source = "src", purge = true,
    }"#;
    s.run_with(code, true);
    assert!(s.path("out/stale").exists());

    let report = s.run(code);
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert!(s.path("out/sub/keep").exists());
    for gone in ["out/stale", "out/sub/old", "out/link"] {
        assert!(s.path(gone).symlink_metadata().is_err(), "{gone}");
    }
    // The link went, not what it led to.
    assert!(s.path("precious/file").exists());
    assert_eq!(s.run(code).status, Status::Unchanged);

    // A linked directory is not emptied in place of a real one.
    fs::remove_dir_all(s.path("out/sub")).unwrap();
    symlink(s.path("precious"), s.path("out/sub")).unwrap();
    assert!(error(&s.run(code)).contains("is a symlink"));
    assert!(s.path("precious/file").exists());
}

#[test]
fn a_purged_directory_has_one_source() {
    let s = Sandbox::new();
    fs::create_dir(s.path("src")).unwrap();
    fs::write(s.path("src/script"), "").unwrap();
    let folder = r#"caravel.core.File{path = "ROOT/out", ensure = "directory", source = "src", purge = true}"#;
    let other = r#"caravel.core.File{path = "ROOT/out/other", content = "x"}"#;
    let run = |code: &str| s.run(code);
    let report = run(&format!("{folder}\n{other}"));
    assert!(error(&report).contains("is purged"), "{:?}", report.error);
    assert!(error(&run(&format!("{other}\n{folder}"))).contains("is purged"));
    // One that is in the source can have settings of its own.
    let script = r#"caravel.core.File{path = "ROOT/out/script", mode = "0755"}"#;
    let code = format!("{folder}\n{script}");
    assert_eq!(run(&code).status, Status::Changed);
    assert_eq!(mode_of(s.path("out/script")), 0o755);
    assert_eq!(run(&code).status, Status::Unchanged);
}

/// Files with these paths, each with its own path as the content.
fn fill(s: &Sandbox, paths: &[&str]) {
    for path in paths {
        let file = s.path(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, path).unwrap();
    }
}

/// What a report says that it deletes, by name.
fn removed(report: &Report) -> Vec<String> {
    let changes = report.resources.iter().flat_map(|r| &r.changes);
    let gone = changes.filter(|c| c.property == "ensure" && c.new == "absent");
    gone.filter_map(|c| c.item.clone()).collect()
}

#[test]
fn a_purge_spares_what_is_in_keep() {
    let s = Sandbox::new();
    fill(
        &s,
        &[
            "src/a.conf",
            "src/sub/b.conf",
            "out/mine.conf",
            "out/old.conf",
            "out/sub/c.conf",
            "out/sub/old",
            "out/extra/my2.conf",
            "out/extra/old",
            "out/extra/deep/old",
            "out/whole/x/y",
            "out/whole.d/z",
            "out/empty/old",
        ],
    );
    let keep = r#"{ "ROOT/out//mine.conf", "./sub/c.conf", "extra/my2.conf", "whole/", "none", "empty/none" }"#;
    let code = |source: &str| {
        format!(
            r#"caravel.core.File{{
              path = "ROOT/out", ensure = "directory", {source} purge = true, keep = {keep},
            }}"#
        )
    };
    let with = code(r#"source = "src","#);
    let gone = [
        "old.conf",
        "whole.d",
        "sub/old",
        "empty/old",
        "extra/deep",
        "extra/old",
    ];
    let sorted = |mut all: Vec<String>| {
        all.sort();
        all
    };
    let wanted = sorted(gone.map(String::from).to_vec());
    let check = s.run_with(&with, true);
    assert_eq!(sorted(removed(&check)), wanted, "{:?}", check.error);
    assert!(s.path("out/old.conf").exists());
    let report = s.run(&with);
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert_eq!(removed(&report), removed(&check));
    for stays in [
        "mine.conf",
        "a.conf",
        "sub/b.conf",
        "sub/c.conf",
        "extra/my2.conf",
        "whole/x/y",
        "empty",
    ] {
        assert!(s.path("out").join(stays).exists(), "{stays}");
    }
    for gone in gone {
        assert!(!s.path("out").join(gone).exists(), "{gone}");
    }
    assert_eq!(s.run(&with).status, Status::Unchanged);

    // Without a source, only what is in the list stays.
    let report = s.run(&code(""));
    assert_eq!(removed(&report), ["a.conf", "sub/b.conf"]);
    assert!(s.path("out/sub/c.conf").exists() && s.path("out/whole/x/y").exists());
    assert_eq!(s.run(&code("")).status, Status::Unchanged);

    let empty =
        r#"caravel.core.File{ path = "ROOT/out", ensure = "directory", purge = true, keep = {} }"#;
    assert_eq!(s.run(empty).status, Status::Changed);
    assert_eq!(fs::read_dir(s.path("out")).unwrap().count(), 0);
    // One that is not there is made.
    fs::remove_dir(s.path("out")).unwrap();
    assert_eq!(s.run(empty).status, Status::Changed);
    assert!(s.path("out").is_dir());
}

#[test]
fn what_is_in_keep_can_be_declared_before_or_after() {
    let s = Sandbox::new();
    fill(&s, &["src/a", "out/old"]);
    let mine = r#"local mine = caravel.core.File{ path = "ROOT/out/mine", content = "x" }"#;
    let deep = r#"caravel.core.File{ path = "ROOT/out/extra/sub/f", content = "x" }"#;
    fs::create_dir_all(s.path("out/extra/sub")).unwrap();
    let purge = |keep: &str| {
        format!(
            r#"caravel.core.File{{
              path = "ROOT/out", ensure = "directory", source = "src", purge = true, keep = {keep},
            }}"#
        )
    };
    let all = purge(r#"{ mine.path, "extra" }"#);
    let code = format!("{mine}\n{all}\n{deep}");
    assert_eq!(s.run(&code).status, Status::Changed);
    assert!(s.path("out/mine").exists() && s.path("out/extra/sub/f").exists());
    assert_eq!(s.run(&code).status, Status::Unchanged);

    for code in [
        format!("{}\n{mine}", purge(r#"{ "extra" }"#)),
        format!("{mine}\n{}", purge(r#"{ "extra" }"#)),
    ] {
        let report = s.run(&code);
        let said = error(&report);
        assert!(said.contains("is declared, but"), "{said}");
        assert!(said.contains("neither its source nor its keep"), "{said}");
        assert!(s.path("out/mine").exists());
    }
}

/// A link that stays is only a name for something else.
#[test]
fn links_in_keep_stay_and_nothing_behind_them_is_touched() {
    let s = Sandbox::new();
    fill(
        &s,
        &["away/f", "away/g", "out/old", "out/real/r1", "out/real/r2"],
    );
    symlink(s.path("away"), s.path("out/dir")).unwrap();
    symlink(s.path("away"), s.path("out/above")).unwrap();
    symlink(s.path("away/f"), s.path("out/file")).unwrap();
    symlink("nowhere", s.path("out/broken")).unwrap();
    symlink(s.path("away"), s.path("out/gone")).unwrap();
    let code = |keep: &str| {
        format!(
            r#"caravel.core.File{{ path = "ROOT/out", ensure = "directory", purge = true, keep = {{ {keep} }} }}"#
        )
    };
    let links = r#""dir", "above/f", "file", "broken""#;
    let report = s.run(&code(links));
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert_eq!(removed(&report), ["gone", "old", "real"]);
    for link in ["dir", "above", "file", "broken"] {
        assert!(s.path("out").join(link).is_symlink(), "{link}");
    }
    assert!(s.path("away/f").exists() && s.path("away/g").exists());

    // What such a link leads to may be in the same folder, where the purge would delete it.
    fill(&s, &["out/releases/1/f", "out/releases/2/f"]);
    for (link, to, entry) in [
        ("current", "releases/2", "current"),
        ("current", "releases/2", "current/f"),
        ("first", "current", "first"),
    ] {
        let _ = fs::remove_file(s.path("out").join(link));
        symlink(to, s.path("out").join(link)).unwrap();
        for check in [true, false] {
            let report = s.run_with(&code(&format!("{links}, \"{entry}\"")), check);
            let said = error(&report);
            assert!(said.contains("and purge would delete"), "{said}");
            assert!(s.path("out/releases/1/f").exists());
        }
    }
    let both = code(&format!("{links}, \"first\", \"current\", \"releases/2\""));
    assert_eq!(removed(&s.run(&both)), ["releases/1"]);
    assert!(s.path("out/first/f").exists());

    // The folder itself can be a link. Entries go by the path that is declared.
    symlink(s.path("out"), s.path("other")).unwrap();
    fill(&s, &["out/old"]);
    let other = both.replace("ROOT/out", "ROOT/other");
    assert_eq!(removed(&s.run(&other)), ["old"]);
    assert!(s.path("other").is_symlink() && s.path("out/releases/2/f").exists());
}

#[test]
fn unsuitable_entries_of_keep_are_rejected() {
    let s = Sandbox::new();
    fill(&s, &["src/a", "src/sub/b", "out/old"]);
    for (parameters, expected) in [
        ("purge = true", "keep = {} empties it"),
        (
            r#"source = "src", keep = { "x" }"#,
            "keep needs purge = true",
        ),
        (
            r#"purge = true, keep = { "/srv/x" }"#,
            "\"/srv/x\", which is not in",
        ),
        (r#"purge = true, keep = { "ROOT/out2" }"#, "which is not in"),
        (r#"purge = true, keep = { "ROOT" }"#, "which is not in"),
        (r#"purge = true, keep = { "a/../../x" }"#, "has '..' in it"),
        (
            r#"purge = true, keep = { "ROOT/out/../x" }"#,
            "has '..' in it",
        ),
        (
            r#"purge = true, keep = { "ROOT/out/" }"#,
            "the folder itself",
        ),
        (r#"purge = true, keep = { "." }"#, "the folder itself"),
        (r#"purge = true, keep = { "" }"#, "the folder itself"),
        (
            r#"source = "src", purge = true, keep = { "x", "sub/b" }"#,
            "\"sub/b\", which its source has too",
        ),
        (
            r#"source = "src", purge = true, keep = { "ROOT/out/sub" }"#,
            "which its source has too",
        ),
        (
            r#"source = "src", purge = true, keep = { "a/x" }"#,
            "but a is no folder in its source",
        ),
        (r#"purge = true, keep = "x""#, "keep must be a list"),
        (r#"purge = true, keep = { "a\nb/../c" }"#, r#""a\nb/../c""#),
    ] {
        let code = format!(
            r#"caravel.core.File{{path = "ROOT/out", ensure = "directory", {parameters}}}"#
        );
        for check in [true, false] {
            let report = s.run_with(&code, check);
            let said = error(&report);
            assert!(said.contains(expected), "{parameters}: {said}");
        }
        assert!(s.path("out/old").exists() && !s.path("out/a").exists());
    }
    let report = s.run(r#"caravel.core.File{ path = "ROOT/out", purge = true, keep = {} }"#);
    assert!(error(&report).contains("purge needs ensure = \"directory\""));
}

#[test]
fn unsuitable_folders_are_rejected() {
    let s = Sandbox::new();
    fs::create_dir_all(s.path("src")).unwrap();
    fs::write(s.path("src/key.age"), "").unwrap();
    fs::write(s.path("file"), "").unwrap();
    for (parameters, expected) in [
        (r#"ensure = "directory", source = "src""#, "is encrypted"),
        (
            r#"ensure = "directory", source = "file""#,
            "must be a folder",
        ),
        (r#"ensure = "directory", source = "none""#, "none"),
        (r#"source = "src""#, "copy it with ensure"),
        (r#"ensure = "directory", purge = true"#, "purge needs"),
    ] {
        let code = format!(r#"caravel.core.File{{path = "ROOT/out", {parameters}}}"#);
        let report = s.run(&code);
        assert!(error(&report).contains(expected), "{:?}", report.error);
        assert!(!s.path("out").exists());
    }
}

#[test]
fn unsuitable_users_and_groups_are_rejected() {
    let s = Sandbox::new();
    for (code, expected) in [
        (r#"Group{name = "-r"}"#, "not a valid group name"),
        (
            r#"Group{name = "root", ensure = "absent"}"#,
            "cannot be removed",
        ),
        (r#"User{name = "a:b"}"#, "not a valid user name"),
        (
            r#"User{name = "a", groups = {"b,c"}}"#,
            "not a valid group name",
        ),
        (
            r#"User{name = "root", ensure = "absent"}"#,
            "cannot be removed",
        ),
        (
            r#"User{name = "a", ensure = "absent", uid = 1}"#,
            "only remove_home",
        ),
        (
            r#"User{name = "a", remove_home = true}"#,
            "remove_home is only valid",
        ),
        (
            r#"User{name = "a", exact_groups = true}"#,
            "exact_groups needs groups",
        ),
        (
            r#"User{name = "a", home = "x"}"#,
            "home must be an absolute path",
        ),
        (
            r#"User{name = "a", comment = "x:y"}"#,
            "comment must not contain",
        ),
    ] {
        let report = s.run_with(&format!("caravel.core.{code}"), true);
        assert!(
            error(&report).contains(expected),
            "{code}: {:?}",
            report.error
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn reads_existing_users_and_groups() {
    let s = Sandbox::new();
    let report = s.run_with(
        r#"
        local g = caravel.core.Group{name = "root", gid = 0}
        local u = caravel.core.User{name = "root", uid = 0, group = "root", groups = {"root"}}
        assert(g.gid == 0 and u.uid == 0 and u.group == "root" and u.ensure == "present")
        assert(caravel.core.User{name = "no-such-user", ensure = "absent"}.uid == nil)
    "#,
        true,
    );
    assert_eq!(report.status, Status::Unchanged, "{:?}", report.error);
}

#[test]
fn file_line_edits_one_line() {
    let s = Sandbox::new();
    fs::write(s.path("conf"), "a\n#Root yes\nb\n").unwrap();
    fs::set_permissions(s.path("conf"), fs::Permissions::from_mode(0o640)).unwrap();
    let code = r#"
        local l = caravel.core.FileLine{path = "ROOT/conf", line = "Root no", match = "^#?Root", validate = "grep -q Root %s"}
        if l.changed then print(l.path) end
    "#;
    assert_eq!(s.run_with(code, true).status, Status::WouldChange);
    assert_eq!(s.run(code).status, Status::Changed);
    assert_eq!(
        fs::read_to_string(s.path("conf")).unwrap(),
        "a\nRoot no\nb\n"
    );
    assert_eq!(mode_of(s.path("conf")), 0o640);
    assert_eq!(s.run(code).status, Status::Unchanged);

    // A failed check leaves the file alone.
    let bad = r#"caravel.core.FileLine{path = "ROOT/conf", line = "c", validate = "false %s"}"#;
    assert!(error(&s.run(bad)).contains("validation failed"));
    assert_eq!(
        fs::read_to_string(s.path("conf")).unwrap(),
        "a\nRoot no\nb\n"
    );

    // Several lines of one file, or the same one again.
    let two = r#"
        caravel.core.FileLine{path = "ROOT/conf", line = "c"}
        caravel.core.FileLine{path = "ROOT/conf", line = "d"}
    "#;
    assert_eq!(s.run(two).summary.changed, 2);
    let same = r#"
        caravel.core.FileLine{path = "ROOT/conf", line = "x=1", match = "^x="}
        caravel.core.FileLine{path = "ROOT/conf", line = "x=2", match = "^x="}
    "#;
    assert_eq!(s.run(same).summary.changed, 2);
    assert!(
        fs::read_to_string(s.path("conf"))
            .unwrap()
            .ends_with("x=2\n")
    );
}

#[test]
fn file_line_needs_a_real_file() {
    let s = Sandbox::new();
    let line = r#"caravel.core.FileLine{path = "ROOT/f", line = "x"}"#;
    assert!(error(&s.run(line)).contains("does not exist"));
    let after = format!("caravel.core.File{{path = \"ROOT/f\"}}\n{line}");
    assert_eq!(s.run_with(&after, true).summary.would_change, 2);
    fs::write(s.path("real"), "").unwrap();
    symlink(s.path("real"), s.path("f")).unwrap();
    assert!(error(&s.run(line)).contains("is a symlink"));
    assert_eq!(fs::read_to_string(s.path("real")).unwrap(), "");
}

#[test]
fn a_sensitive_line_and_a_password_stay_out_of_the_report() {
    let s = Sandbox::new();
    fs::write(s.path("f"), "").unwrap();
    let report = s.run(
        r#"caravel.core.FileLine{path = "ROOT/f", line = "token=hush", match = "token=", sensitive = true}"#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert!(!serde_json::to_string(&report).unwrap().contains("hush"));
    let report = s.run_with(
        r#"caravel.core.User{name = "no-such-user", password = "hunter2"}"#,
        true,
    );
    assert!(error(&report).contains("takes a hash"));
    assert!(!serde_json::to_string(&report).unwrap().contains("hunter2"));
    let report = s.run_with(
        r#"caravel.core.User{name = "no-such-user", password = "$6$salt$hush"}"#,
        true,
    );
    assert!(!serde_json::to_string(&report).unwrap().contains("hush"));
}

#[test]
fn a_mistake_further_on_stops_the_run_before_the_first_change() {
    let s = Sandbox::new();
    let first = r#"local f = caravel.core.File{path = "ROOT/first", content = "x"}"#;
    for (code, message) in [
        (
            r#"caravel.core.File{path = "ROOT/b", contnt = "x"}"#,
            "unknown field `contnt`",
        ),
        (
            "caravel.core.Fiel{path = \"ROOT/b\"}",
            "caravel.core has no 'Fiel'; did you mean 'File'?",
        ),
        ("caravel.core.Banana{}", "caravel.core has no 'Banana'"),
        ("print(nothing)", "undefined variable 'nothing'"),
        (
            "if f.owner == nil then caravel.core.Fiel{} end",
            "no 'Fiel'",
        ),
    ] {
        let report = s.run(&format!("{first}\n{code}"));
        assert!(error(&report).contains(message), "{}", error(&report));
        assert!(!s.path("first").exists(), "{code}");
        assert_eq!(report.summary.changed, 0);
        assert_eq!(serde_json::to_value(report.mode).unwrap(), "apply");
    }
}

#[test]
fn code_that_uses_properties_is_not_refused_before_the_run() {
    let s = Sandbox::new();
    let report = s.run(
        r#"
        local f = caravel.core.File{path = "ROOT/f", content = "x"}
        assert(f.changed)
        local mode = f.mode .. ""
        caravel.core.File{path = "ROOT/g", content = `{mode} {string.len(f.owner)}`}
        "#,
    );
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
}

/// A user can make one in their home, and must not stop the run of root with it.
#[test]
fn a_link_to_a_name_that_is_not_text() {
    use std::os::unix::ffi::OsStrExt;
    let s = Sandbox::new();
    let odd = std::ffi::OsStr::from_bytes(b"/x\xff");
    symlink(odd, s.path("link")).unwrap();
    let link = |target: &str| {
        format!(r#"local l = caravel.core.File{{ path = "ROOT/link", ensure = "link"{target} }}"#)
    };
    let check = s.run_with(&link(r#", target = "/y""#), true);
    assert_eq!(check.resources[0].changes[0].old, "/x\u{fffd}");
    let gone = r#"local l = caravel.core.File{ path = "ROOT/link", ensure = "absent" }"#;
    let check = s.run_with(
        &format!("{gone}\nassert(l.path and l.target == \"(unknown)\")"),
        true,
    );
    assert_eq!(check.error, None);
    let run = s.run(&format!(
        "{}\nassert(l.target == \"/y\")",
        link(r#", target = "/y""#)
    ));
    assert_eq!(run.error, None);
}
