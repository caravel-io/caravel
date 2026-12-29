//! `caravel reports`: what earlier runs did.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use common::Project;
use serde_json::Value;

fn project() -> Project {
    let manifest = r#"
        caravel.core.File{ path = "OUT/motd", content = "hello\n" }
        caravel.core.Exec{ command = "exit 3", unless = "test ! -e OUT/fail", name = "check" }
    "#;
    Project::new(&[("Caravel.toml", ""), ("init.cvl", manifest)])
}

fn folder(p: &Project) -> PathBuf {
    p.home("admin").join(".local/state/caravel/state/reports")
}

fn list(p: &Project) -> Vec<Value> {
    let run = p.run(&["reports", "--output", "json"]);
    serde_json::from_str(&run.ok().output).unwrap()
}

fn set(p: &Project, text: &str) {
    let folder = p.home("admin").join(".config");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("reports.toml"), text).unwrap();
}

#[test]
fn runs_are_kept_and_shown() {
    let p = project();
    p.check().ok();
    p.run(&["reports"]).ok().says("nothing is kept");
    assert!(!folder(&p).exists());

    let first = p.apply();
    let id = first.ok().report["run_id"].as_str().unwrap().to_string();
    p.apply().ok();
    fs::write(p.root("out/fail"), "").unwrap();
    let failed = p.apply();
    assert!(!failed.success);

    let all = list(&p);
    let states: Vec<&str> = all.iter().filter_map(|r| r["status"].as_str()).collect();
    assert_eq!(states, ["failed", "unchanged", "changed"]);
    assert_eq!(all[2]["run_id"], id.as_str());
    assert_eq!(all[2]["commit"], Value::Null);

    let shown = p.run(&["reports"]);
    let lines: Vec<&str> = shown.ok().output.lines().collect();
    assert_eq!(lines.len(), 3, "{}", shown.output);
    assert!(lines[2].contains(&format!("  {}  1 changed ", &id[..8])));
    assert!(lines[2].ends_with("init.cvl"));

    p.run(&["reports", &id[..8]])
        .ok()
        .says(&format!("run       {id}"))
        .says("changed: File ")
        .says("1 unchanged, 1 changed");
    // The very report.
    let whole = p.run(&["reports", &id, "--output", "json"]);
    let whole: Value = serde_json::from_str(&whole.ok().output).unwrap();
    assert_eq!(whole, first.report);
    let id = failed.report["run_id"].as_str().unwrap();
    p.run(&["reports", id])
        .ok()
        .says("failed: Exec check at init.cvl:3");

    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(folder(&p)), 0o700);
    for entry in fs::read_dir(folder(&p)).unwrap() {
        assert_eq!(mode(entry.unwrap().path()), 0o600);
    }
    for (wrong, why) in [
        ("abc", "at least the first 4"),
        ("../x", "at least the first 4"),
        ("ffffffffffff", "no run with the ID"),
    ] {
        p.run(&["reports", wrong]).fails_with(why);
    }
}

#[test]
fn a_damaged_report_does_not_hide_the_others() {
    let p = project();
    p.apply().ok();
    fs::write(folder(&p).join("000000000000001-abcd.json.gz"), "x").unwrap();
    fs::write(folder(&p).join("999999999999999-abce.json.gz"), "x").unwrap();
    p.run(&["reports"])
        .ok()
        .says("1 changed")
        .says("warning: reading ");
    p.run(&["reports", "abce"]).fails_with("reading ");
}

#[test]
fn only_so_many_are_kept() {
    let p = project();
    let config = p.home("admin").join(".config/reports.toml");
    let config = config.to_str().unwrap();
    let manifest = p.root("repo/init.cvl");
    let apply = || {
        p.run(&["apply", manifest.to_str().unwrap(), "--config", config])
            .ok()
            .output
            .clone()
    };
    let count = || fs::read_dir(folder(&p)).map_or(0, Iterator::count);
    set(&p, "[reports]\ncount = 2\n");
    for _ in 0..3 {
        apply();
    }
    assert_eq!(count(), 2);
    set(&p, "[reports]\ncount = 0\n");
    apply();
    assert_eq!(count(), 0);

    // It is no reason for a run to fail.
    set(&p, "");
    fs::remove_dir_all(folder(&p)).unwrap();
    fs::write(folder(&p), "").unwrap();
    assert!(apply().contains("warning: `caravel reports` will not have this run"));
}

#[test]
fn a_run_that_cannot_begin_writes_a_report_too() {
    let p = project();
    let run = p.run(&["apply", "nothing.cvl"]);
    let report = &run.fails_with("nothing.cvl").report;
    assert_eq!(report["status"], "failed");
    assert_eq!(report["manifest"], "nothing.cvl");
    assert!(report["error"].as_str().unwrap().contains("nothing.cvl"));
    assert_eq!(report["resources"], serde_json::json!([]));
    p.run(&["reports"]).ok().says("nothing is kept");
}
