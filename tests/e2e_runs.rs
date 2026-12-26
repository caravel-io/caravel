//! Whole runs: several resources, check mode, failures, and the report.

mod common;
use common::Project;

const TREE: &str = r#"
local File = caravel.core.File
File{ path = "OUT/app", ensure = "directory", mode = "0750" }
File{ path = "OUT/app/conf", content = "a = 1\n" }
File{ path = "OUT/current", ensure = "link", target = "OUT/app/conf" }
File{ path = "OUT/stale", ensure = "absent" }
caravel.core.Exec{ command = "echo built > OUT/app/stamp", creates = "OUT/app/stamp" }
"#;

#[test]
fn check_predicts_what_apply_does_and_a_second_run_is_quiet() {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", TREE)]);
    std::fs::write(p.root("out/stale"), "old").unwrap();
    assert_eq!(p.check().ok().counts(), (0, 0, 5, 0, 0));
    assert!(p.out_exists("stale") && !p.out_exists("app"));
    assert_eq!(p.apply().ok().counts(), (0, 5, 0, 0, 0));
    assert_eq!(p.apply().ok().counts(), (5, 0, 0, 0, 0));
    assert_eq!(p.check().ok().counts(), (5, 0, 0, 0, 0));
    assert!(!p.out_exists("stale"));
    assert_eq!(p.out("current"), "a = 1\n");
    assert_eq!(p.out_mode("app"), 0o750);

    // Drift is put right.
    std::fs::write(p.root("out/app/conf"), "tampered").unwrap();
    assert_eq!(p.apply().ok().counts(), (4, 1, 0, 0, 0));
    assert_eq!(p.out("app/conf"), "a = 1\n");
}

#[test]
fn a_failure_stops_the_run_and_skips_queued_work() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
caravel.core.File{ path = "OUT/a", on_change = function() caravel.core.Exec{ command = "touch OUT/reloaded" } end }
caravel.core.Exec{ command = "exit 7" }
caravel.core.File{ path = "OUT/never" }
"#,
        ),
    ]);
    let run = p.apply();
    run.fails_with("failed: Exec ");
    assert_eq!(run.counts(), (0, 1, 0, 1, 1));
    assert_eq!(run.report["status"], "failed");
    assert!(run.report["error"].as_str().unwrap().contains("init.cvl:3"));
    assert!(p.out_exists("a") && !p.out_exists("never") && !p.out_exists("reloaded"));
}

#[test]
fn a_mistake_in_a_manifest_is_one_line_with_its_place() {
    for (code, message) in [
        ("local x = present", "undefined variable 'present'"),
        (
            "local t = {}\nprint(t.a.b)",
            "attempt to index nil with 'b'",
        ),
        ("print(facts.os.idd)", "facts.os has no 'idd'"),
        ("caravel.apche.X{}", "there is no module 'apche'"),
        ("error('no port')", "no port"),
    ] {
        let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", code)]);
        let line = code.lines().count();
        let run = p.apply();
        run.fails_with(&format!("failed: init.cvl:{line}: {message}"));
        let error = run.report["error"].as_str().unwrap();
        assert!(!error.contains('\n'), "{error}");
    }
}

#[test]
fn the_report_describes_the_run() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"caravel.core.File{ path = "OUT/f", content = "x" }"#,
        ),
    ]);
    let report = p.apply().ok().report.clone();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["mode"], "apply");
    assert_eq!(report["status"], "changed");
    assert_eq!(report["resources"][0]["type"], "File");
    assert_eq!(report["resources"][0]["line"], 1);
    assert_eq!(report["resources"][0]["changes"][1]["property"], "content");
    assert!(report["facts"]["os"]["id"].is_string());
    assert!(report["manifest"].as_str().unwrap().ends_with("init.cvl"));
}

#[test]
fn a_new_project_works_from_the_first_command() {
    let p = Project::new(&[]);
    p.run(&["project", "init", "fresh"]).ok();
    p.run(&["project", "validate", "fresh"]).ok();
    let check = p.run(&["apply", "fresh", "--check"]);
    assert_eq!(check.ok().counts().3, 0);
    assert!(p.root("repo/fresh/data/common.cvl").is_file());
}

#[test]
fn exec_options_through_a_real_run() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
local Exec = caravel.core.Exec
local r = Exec{ command = "echo $GREETING; exit 3", environment = { GREETING = "ahoy" }, returns = { 3 } }
assert(r.exit_code == 3 and r.stdout == "ahoy\n")
Exec{ command = "test -f OUT/flag || { touch OUT/flag; exit 1; }", tries = 2 }
Exec{ command = "false", onlyif = "test -e OUT/nothing" }
Exec{ command = "pwd > OUT/cwd", cwd = "OUT" }
"#,
        ),
    ]);
    assert_eq!(p.apply().ok().counts(), (1, 3, 0, 0, 0));
    assert!(p.out("cwd").trim().ends_with("out"));

    p.write(
        "init.cvl",
        r#"caravel.core.Exec{ command = "sleep 30", timeout = 1 }"#,
    );
    p.apply().fails_with("timed out");
}

#[test]
fn pcall_cannot_hide_a_failed_resource() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
pcall(function() caravel.core.File{ path = "relative" } end)
caravel.core.File{ path = "OUT/after" }
"#,
        ),
    ]);
    p.apply().fails_with("must be absolute");
    assert!(!p.out_exists("after"));
}

#[test]
fn several_fact_directories_and_an_executable_fact() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new(&[(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/f", content = `{facts.role} {facts.rack}` }"#,
    )]);
    p.fact("role.yaml", "role: base\n");
    let script = p.root("facts.d/rack.sh");
    std::fs::write(&script, "#!/bin/sh\necho 'rack: r12'\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir(p.root("more")).unwrap();
    std::fs::write(p.root("more/role.yaml"), "role: override\n").unwrap();

    p.apply().ok();
    assert_eq!(p.out("f"), "base r12");

    let dirs = format!(
        "{}:{}",
        p.root("facts.d").display(),
        p.root("more").display()
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(["facts", "role"])
        .env("CARAVEL_FACTS_DIR", dirs)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "override\n");
}
