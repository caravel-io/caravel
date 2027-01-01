//! `caravel history`: old versions of files, and putting them back.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::{Project, Run};
use serde_json::Value;

fn project(manifest: &str) -> Project {
    Project::new(&[("Caravel.toml", ""), ("init.cvl", manifest)])
}

fn state(p: &Project) -> PathBuf {
    p.home("admin").join(".local/state/caravel/state")
}

/// What `caravel history` shows of a file under `OUT`.
fn kept(p: &Project, name: &str) -> Vec<Value> {
    let path = p.root("out").join(name);
    let run = p.run(&["history", path.to_str().unwrap(), "--output", "json"]);
    serde_json::from_str(&run.ok().output).unwrap()
}

fn restore(p: &Project, hash: &str) -> Run {
    p.run(&["history", "restore", hash])
}

/// The hash of the old content of a file, from the report.
fn reported(run: &Run) -> String {
    let changes = run.report["resources"][0]["changes"].as_array().unwrap();
    let content = changes.iter().find(|c| c["property"] == "content").unwrap();
    content["old"].as_str().unwrap().to_string()
}

#[test]
fn a_mistake_can_be_taken_back() {
    let p = project(r#"caravel.core.File{ path = "OUT/motd", content = "oops\n", mode = "0600" }"#);
    let file = p.root("out/motd");
    fs::write(&file, "by hand\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).unwrap();

    // Checking keeps nothing.
    p.check().ok();
    assert!(!state(&p).join("history").exists());
    p.run(&["history"]).ok().says("nothing is kept");

    let run = p.apply();
    let hash = reported(run.ok());
    let all = kept(&p, "motd");
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["sha256"], hash.as_str());
    assert_eq!(all[0]["run"], run.report["run_id"]);
    assert_eq!(
        (&all[0]["mode"], &all[0]["how"]),
        (&"0664".into(), &"replaced".into())
    );
    p.run(&["history"])
        .ok()
        .says(&hash[..12])
        .says("(replaced at init.cvl:1)");
    let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(state(&p).join("history")), 0o700);
    assert_eq!(mode(state(&p).join("history").join(&hash)), 0o600);

    // The hash of the report works as it is, and its start too.
    restore(&p, &hash[..8])
        .ok()
        .says("restored: ")
        .says("its next run will undo this");
    assert_eq!(
        (p.out("motd").as_str(), p.out_mode("motd")),
        ("by hand\n", 0o664)
    );
    restore(&p, &hash).ok().says("unchanged: ");

    // And back again.
    let all = kept(&p, "motd");
    assert_eq!(all[0]["how"], "restored");
    restore(&p, all[0]["sha256"].as_str().unwrap()).ok();
    assert_eq!(
        (p.out("motd").as_str(), p.out_mode("motd")),
        ("oops\n", 0o600)
    );

    restore(&p, "0000").fails_with("no version with the hash 0000");
    restore(&p, "../x").fails_with("at least the first 4");
}

#[test]
fn a_deleted_folder_is_found_by_way_of_a_link() {
    let p = project(r#"caravel.core.File{ path = "OUT/dir", ensure = "absent", force = true }"#);
    fs::create_dir_all(p.root("out/dir/deep")).unwrap();
    fs::write(p.root("out/dir/deep/f"), "x").unwrap();
    std::os::unix::fs::symlink(p.root("out"), p.root("out/link")).unwrap();
    p.apply().ok();
    assert!(!p.root("out/dir").exists());
    for name in ["dir/deep/f", "link/dir/deep/f", "link/dir", "dir"] {
        assert_eq!(kept(&p, name).len(), 1, "{name}");
    }
}

#[test]
fn what_a_purge_without_a_source_deletes_is_kept() {
    let p = project(
        r#"caravel.core.File{ path = "OUT/dir", ensure = "directory", purge = true, keep = { "sub/mine" } }"#,
    );
    fs::create_dir_all(p.root("out/dir/sub/deep")).unwrap();
    for name in ["dir/old", "dir/sub/old", "dir/sub/deep/old", "dir/sub/mine"] {
        fs::write(p.root("out").join(name), name).unwrap();
    }
    p.apply().ok().says("old removed");
    for name in ["dir/old", "dir/sub/old", "dir/sub/deep/old"] {
        assert!(!p.out_exists(name), "{name}");
        assert_eq!(kept(&p, name).len(), 1, "{name}");
    }
    assert_eq!(p.out("dir/sub/mine"), "dir/sub/mine");
}

#[test]
fn everything_that_changes_files_keeps_them() {
    let p = project(
        r#"
local File = caravel.core.File
File{ path = "OUT/gone", ensure = "absent" }
caravel.core.FileLine{ path = "OUT/line", line = "b" }
File{ path = "OUT/dir", ensure = "directory", source = "files", purge = true }
File{ path = "OUT/template", template = "t.tmpl" }
File{ path = "OUT/mode", mode = "0600" }
"#,
    );
    p.write("files/new", "new");
    p.write("t.tmpl", "new");
    fs::create_dir_all(p.root("out/dir/deep/er")).unwrap();
    for name in [
        "gone",
        "line",
        "dir/new",
        "dir/extra",
        "dir/deep/er/f",
        "template",
        "mode",
    ] {
        fs::write(p.root("out").join(name), format!("old {name}\n")).unwrap();
    }
    p.apply().ok();
    let names = [
        "gone",
        "line",
        "dir/new",
        "dir/extra",
        "dir/deep/er/f",
        "template",
    ];
    for name in names {
        let all = kept(&p, name);
        assert_eq!(all.len(), 1, "{name}");
        let deleted = ["gone", "dir/extra", "dir/deep/er/f"].contains(&name);
        assert_eq!(
            all[0]["how"],
            if deleted { "deleted" } else { "replaced" },
            "{name}"
        );
    }
    // The content of this one is still there.
    assert!(kept(&p, "mode").is_empty());
    assert_eq!(kept(&p, "dir").len(), 3);
    assert_eq!(kept(&p, "").len(), names.len());

    // Nothing more once nothing changes.
    let index = || fs::read(state(&p).join("history/index.jsonl")).unwrap();
    let before = index();
    p.apply().ok();
    assert_eq!(before, index());

    let deep = kept(&p, "dir/deep/er/f")[0]["sha256"]
        .as_str()
        .unwrap()
        .to_string();
    restore(&p, &deep).fails_with("deep/er is gone; make it first");
    fs::create_dir_all(p.root("out/dir/deep/er")).unwrap();
    restore(&p, &deep)
        .ok()
        .says("at init.cvl:5, so its next run will undo this");
    assert_eq!(p.out("dir/deep/er/f"), "old dir/deep/er/f\n");

    let gone = kept(&p, "gone")[0]["sha256"].as_str().unwrap().to_string();
    fs::create_dir(p.root("out/gone")).unwrap();
    restore(&p, &gone).fails_with("is not a file any more");
    fs::remove_dir(p.root("out/gone")).unwrap();
    // Nothing manages it any more.
    p.write("init.cvl", "");
    p.apply().ok();
    let run = restore(&p, &gone);
    assert!(!run.ok().output.contains("undo"), "{}", run.output);
}

#[test]
fn what_is_sensitive_is_kept_and_not_shown() {
    let p = Project::new(&[]);
    p.secrets(&["web1"], "\"data/s.cvl\" = [\"web1\"]");
    let set = |pw: &str| {
        p.edit(
            "data/s.cvl",
            &format!("return {{ pw = caravel.encrypt(\"{pw}\") }}"),
        )
        .ok();
        let run = p.apply();
        assert!(!run.ok().output.contains(pw), "{}", run.output);
        assert!(!run.report.to_string().contains(pw), "{}", run.report);
    };
    p.write(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/a", mode = "0600", content = require("data/s").unseal().pw }"#,
    );
    set("hunter22");
    set("hunter33");
    assert_eq!(p.out("a"), "hunter33");
    // Someone broke it, so put the old one back.
    let old = kept(&p, "a");
    assert_eq!(old.len(), 1);
    let folder = state(&p).join("history");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&folder), 0o700);
    let stored = folder.join(old[0]["sha256"].as_str().unwrap());
    assert_eq!(
        (mode(&stored), fs::read_to_string(stored).unwrap()),
        (0o600, "hunter22".into())
    );
    assert!(
        !restore(&p, old[0]["sha256"].as_str().unwrap())
            .ok()
            .output
            .contains("hunter")
    );
    assert_eq!(p.out("a"), "hunter22");
}

#[test]
fn a_run_goes_on_if_nothing_can_be_kept() {
    let p = project(
        r#"
caravel.core.File{ path = "OUT/a", content = "new" }
caravel.core.File{ path = "OUT/b", content = "new" }
"#,
    );
    fs::write(p.root("out/a"), "old").unwrap();
    fs::write(p.root("out/b"), "old").unwrap();
    fs::create_dir_all(state(&p)).unwrap();
    // Nothing can be made in it, not even by root.
    fs::write(state(&p).join("history"), "").unwrap();
    let run = p.apply();
    run.ok().says("this run keeps no old versions of files");
    assert_eq!(run.output.matches("warning:").count(), 1, "{}", run.output);
    assert_eq!((p.out("a"), p.out("b")), ("new".into(), "new".into()));
}

#[test]
fn the_settings_limit_it() {
    let p = project(r#"caravel.core.File{ path = "OUT/a", content = "new" }"#);
    let config = p.root("config.toml");
    let apply = |settings: &str| {
        fs::write(&config, format!("[history]\n{settings}\n")).unwrap();
        fs::write(p.root("out/a"), "old").unwrap();
        p.run(&["--config", config.to_str().unwrap(), "apply", "."])
    };
    apply("size = \"0\"").ok();
    assert!(kept(&p, "a").is_empty());
    apply("size = \"10kB\"").ok();
    assert_eq!(kept(&p, "a").len(), 1);
    apply("size = \"0\"").ok();
    assert!(kept(&p, "a").is_empty());
    apply("size = \"lots\"").fails_with("write it as 500kB, 100MB or 1GB");
    apply("age = \"0\"").fails_with("is not a length of time");
}
