//! Running a directory of Caravel code: Caravel.toml, require and relative sources.

use std::fs;
use std::path::Path;

use caravel::engine::{self, Options};
use caravel::report::{Report, Status};
use tempfile::TempDir;

/// Write `files` (relative path, contents) into a new directory. `OUT` in contents
/// stands for that directory's `out` folder.
fn project(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("out")).unwrap();
    for (name, contents) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let out = dir.path().join("out");
        fs::write(path, contents.replace("OUT", out.to_str().unwrap())).unwrap();
    }
    dir
}

fn run(path: &Path) -> Report {
    caravel::output::silence();
    engine::apply(path, Options::default()).unwrap()
}

fn open_error(path: &Path) -> String {
    format!(
        "{:#}",
        engine::apply(path, Options::default()).err().unwrap()
    )
}

#[test]
fn init_cvl_alone_requires_and_resolves_sources_from_the_base() {
    let dir = project(&[
        (
            "init.cvl",
            r#"
            local web = require("roles/web")
            assert(require("roles/web") == web, "cached")
            require("roles/db")
            web("a")
        "#,
        ),
        (
            "roles/web.cvl",
            r#"return function(name)
                caravel.core.File{ path = "OUT/" .. name, source = "files/motd" }
            end"#,
        ),
        (
            "roles/db/init.cvl",
            r#"caravel.core.File{ path = "OUT/db" }"#,
        ),
        ("files/motd", "hello"),
    ]);
    let report = run(dir.path());
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
    assert_eq!(
        fs::read_to_string(dir.path().join("out/a")).unwrap(),
        "hello"
    );
    let files: Vec<_> = report
        .resources
        .iter()
        .map(|r| (r.file.as_deref().unwrap(), r.line.unwrap()))
        .collect();
    assert_eq!(files, [("roles/db/init.cvl", 1), ("roles/web.cvl", 2)]);
}

#[test]
fn caravel_toml_chooses_the_entrypoint() {
    let dir = project(&[
        (
            "Caravel.toml",
            "entrypoint = \"manifests/site.cvl\"\ncaravel = \">=0.1\"\n",
        ),
        (
            "manifests/site.cvl",
            r#"caravel.core.File{ path = "OUT/f", source = "files/motd" }"#,
        ),
        ("files/motd", "from base"),
    ]);
    let report = run(dir.path());
    assert_eq!(report.status, Status::Changed, "{:?}", report.error);
}

#[test]
fn bad_directories_do_not_run() {
    let empty = project(&[]);
    assert!(open_error(empty.path()).contains("has no Caravel.toml or init.cvl"));

    for (config, expected) in [
        ("caravel = \">=99\"\nfuture_key = 1\n", "needs caravel >=99"),
        ("entry = \"init.cvl\"\n", "unknown field `entry`"),
        ("entrypoint = \"../x.cvl\"\n", "must be a path below"),
        ("entrypoint = \"missing.cvl\"\n", "finding"),
    ] {
        let dir = project(&[("Caravel.toml", config), ("init.cvl", "")]);
        let message = open_error(dir.path());
        assert!(message.contains(expected), "{config}: {message}");
    }
}

#[test]
fn require_stays_inside_the_base() {
    let outside = project(&[("secret.cvl", "return 1")]);
    for (code, expected) in [
        (r#"require("../secret")"#, "below the base"),
        (r#"require("/etc/passwd")"#, "below the base"),
        (r#"require("link/secret")"#, "leads outside"),
        (r#"require("nothing")"#, "no nothing.cvl"),
        (r#"require("both")"#, "ambiguous"),
        (r#"require("loop")"#, "circular"),
        (r#"require("loop.cvl")"#, "leave the .cvl off"),
    ] {
        let dir = project(&[
            ("init.cvl", code),
            ("both.cvl", ""),
            ("both/init.cvl", ""),
            ("loop.cvl", r#"require("loop")"#),
        ]);
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        let report = run(dir.path());
        assert_eq!(report.status, Status::Failed, "{code}");
        let error = report.error.unwrap();
        assert!(error.contains(expected), "{code}: {error}");
    }
}
