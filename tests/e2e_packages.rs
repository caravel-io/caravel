//! When the package index is refreshed, with an apt that only pretends. `tests/distro/packages.sh`
//! has the real ones.

mod common;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, SystemTime};

use common::{Project, Run};

/// An apt that installs everything in `OUT/index`, which `update` fills with `x` and `y`. It
/// cannot update while `OUT/broken` exists.
fn project(manifest: &str) -> Project {
    let p = Project::new(&[("init.cvl", manifest)]);
    fs::create_dir_all(p.root("bin")).unwrap();
    let programs = [
        (
            "apt-get",
            "case \"$*\" in
             *update)
               echo update >>OUT/updates
               [ ! -e OUT/broken ] || { echo 'E: Failed to fetch a' >&2; exit 100; }
               printf 'x\\ny\\n' >OUT/index ;;
             *) for word; do touch OUT/installed-$word; done ;;
             esac",
        ),
        (
            "dpkg-query",
            "for last; do :; done; [ ! -e OUT/installed-$last ] || echo 'installed|1.0'",
        ),
        (
            "apt-cache",
            "[ -s OUT/index ] || exit 0
             [ -n \"$2\" ] || echo ' 500 http://example.org Packages'
             ! grep -qx \"$2\" OUT/index || printf \"$2:\\n  Installed: 1.0\\n  Candidate: 1.0\\n\"",
        ),
        ("apt-mark", "true"),
        ("dpkg", "echo arm64"),
        // Prints the file, which is no package here.
        ("dpkg-deb", "cat \"$2\""),
    ];
    for (name, code) in programs {
        let path = p.root("bin").join(name);
        let code = code.replace("OUT", &p.root("out").display().to_string());
        fs::write(&path, format!("#!/bin/sh\n{code}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

/// Run `caravel apply`, and require this many refreshes.
fn apply(p: &Project, refreshes: usize, args: &[&str]) -> Run {
    let _ = fs::remove_file(p.root("out/updates"));
    let mut command = p.command_as("admin", &[&["apply", "."], args].concat());
    let path = std::env::var("PATH").unwrap();
    command.env("PATH", format!("{}:{path}", p.root("bin").display()));
    let run = p.finished(command.output().unwrap());
    let updates = fs::read_to_string(p.root("out/updates")).unwrap_or_default();
    assert_eq!(updates.lines().count(), refreshes, "{}", run.output);
    run
}

#[test]
fn installing_refreshes_the_index_once() {
    let p = project("for _, name in {'x', 'y'} do caravel.core.Package{ name = name } end");
    // Nothing is known yet, so the names cannot be checked.
    assert_eq!(apply(&p, 0, &["--check"]).ok().counts().2, 2);
    assert_eq!(apply(&p, 1, &[]).ok().counts().1, 2);
    assert_eq!(apply(&p, 0, &[]).ok().counts().0, 2);
}

#[test]
fn latest_refreshes_an_old_index() {
    let p = project("caravel.core.Package{ name = {'x', 'y'}, ensure = 'latest' }");
    apply(&p, 1, &[]).ok();
    apply(&p, 0, &[]).ok();
    let stamp = p
        .home("admin")
        .join(".local/state/caravel/state/package-index");
    let old = SystemTime::now() - Duration::from_secs(2 * 3600);
    fs::File::options()
        .write(true)
        .open(stamp)
        .and_then(|file| file.set_modified(old))
        .unwrap();
    apply(&p, 0, &["--check"]).ok();
    apply(&p, 1, &[]).ok();
    apply(&p, 0, &[]).ok();
}

#[test]
fn an_unknown_name_is_an_error() {
    let p = project("caravel.core.Package{ name = 'z' }");
    let run = apply(&p, 1, &[]);
    run.fails_with("no package named z\n");
    let run = apply(&p, 0, &["--check"]);
    run.fails_with("no package named z in the package index, which check mode does not refresh");
    p.write(
        "init.cvl",
        "caravel.core.Package{ name = 'z', refresh = false }",
    );
    apply(&p, 0, &[]).fails_with("not refreshed with refresh = false");
    p.write(
        "init.cvl",
        "caravel.core.Package{ name = 'z', ensure = 'absent' }",
    );
    apply(&p, 0, &[]).ok();
}

#[test]
fn a_failed_refresh_is_only_a_warning_if_the_index_will_do() {
    let warning = "warning: the package index could not be refreshed: Failed to fetch a\n";
    let p = project("for _, name in {'x', 'z'} do caravel.core.Package{ name = name } end");
    fs::write(p.root("out/index"), "x\n").unwrap();
    fs::write(p.root("out/broken"), "").unwrap();
    let run = apply(&p, 1, &[]);
    run.says(warning).says("changed: Package x");
    run.fails_with("no package named z; the package index could not be refreshed: Failed to");
    // It is tried again on the next run.
    p.write(
        "init.cvl",
        "caravel.core.Package{ name = 'x', ensure = 'latest' }",
    );
    apply(&p, 1, &[]).ok().says(warning);
    apply(&p, 1, &[]).ok().says(warning);
}

/// The file that an earlier step makes cannot be there in check mode. Without such a step, it has to be.
#[test]
fn a_package_file_may_come_from_an_earlier_step() {
    let control = r"Package: x\nVersion: 1.0\nArchitecture: all\n";
    let p = project("");
    let made = p.root("out/made").display().to_string();
    let package = |name: &str| {
        format!(
            "caravel.core.Package{{ name = \"{name}\", source = \"{made}\", refresh = false }}\n"
        )
    };
    p.write("init.cvl", &package("x"));
    apply(&p, 0, &["--check"]).fails_with(&format!("reading source {made}"));
    let step = format!(
        "caravel.core.Exec{{ command = [[printf '{control}' >{made}]], creates = \"{made}\" }}\n"
    );
    p.write("init.cvl", &(step + &package("x")));
    apply(&p, 0, &["--check"]).ok().says("2 would change");
    assert!(!p.root("out/made").exists());
    p.write("init.cvl", &package("y"));
    fs::write(&made, control.replace("\\n", "\n")).unwrap();
    apply(&p, 0, &["--check"]).fails_with("holds the package x:all, not y");
}
