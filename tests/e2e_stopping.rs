//! Runs that are stopped or fail halfway, and two runs at the same time.

mod common;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use common::{Project, Run};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn start(p: &Project, args: &[&str]) -> Child {
    let mut command = p.command_as("admin", args);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.spawn().unwrap()
}

fn send(child: &Child, signal: Signal) {
    kill(Pid::from_raw(child.id() as i32), signal).unwrap();
}

fn end(p: &Project, child: Child) -> Run {
    p.finished(child.wait_with_output().unwrap())
}

/// A manifest whose last line fails while `OUT/broken` exists. `reload` adds a line to `OUT/log`.
const RELOADS: &str = r#"
local reload = caravel.core.Exec{ name = "reload", command = "echo reload >> OUT/log", on_demand = true }
caravel.core.File{ path = "OUT/conf", content = "1", on_change = reload.run }
caravel.core.Exec{ command = "test ! -e OUT/broken" }
"#;

#[test]
fn a_reload_that_a_failed_run_owes_is_done_by_the_next() {
    let p = Project::new(&[("init.cvl", RELOADS)]);
    std::fs::write(p.root("out/broken"), "").unwrap();
    let run = p.apply();
    assert!(
        run.fails_with("failed")
            .output
            .contains("skipped: Exec reload")
    );
    assert!(!p.out_exists("log"));
    // Still owed after failing again, and a check says so without doing it.
    p.apply().fails_with("skipped: Exec reload");
    std::fs::remove_file(p.root("out/broken")).unwrap();
    let run = p.check();
    assert!(
        run.ok().output.contains("would change: Exec reload"),
        "{}",
        run.output
    );
    assert!(!p.out_exists("log"));
    p.apply().ok();
    assert_eq!(p.out("log"), "reload\n");
    p.apply().ok();
    assert_eq!(p.out("log"), "reload\n");
}

#[test]
fn a_reload_that_fails_is_tried_again() {
    let p = Project::new(&[(
        "init.cvl",
        r#"
local reload = caravel.core.Exec{ name = "reload", command = "test ! -e OUT/broken && echo x >> OUT/log", on_demand = true }
caravel.core.File{ path = "OUT/a", content = "1", on_change = reload.run }
caravel.core.File{ path = "OUT/b", content = "1", on_change = { reload.run, function()
  caravel.core.File{ path = "OUT/c", content = "1" }
end } }
"#,
    )]);
    std::fs::write(p.root("out/broken"), "").unwrap();
    p.apply().fails_with("reload");
    std::fs::remove_file(p.root("out/broken")).unwrap();
    // Another manifest leaves alone what this one owes.
    p.write(
        "other.cvl",
        "caravel.core.File{ path = \"OUT/a\", content = \"1\" }",
    );
    p.run(&["apply", "other.cvl"]).ok();
    p.apply().ok();
    assert_eq!((p.out("log"), p.out("c")), ("x\n".into(), "1".into()));
    p.apply().ok();
    assert_eq!(p.out("log"), "x\n");
}

#[test]
fn a_module_that_fails_halfway_still_owes_its_reload() {
    let module = r#"
export type Params = { name: string }
return function(p: Params)
  caravel.core.File{ path = "OUT/conf", content = "1" }
  caravel.core.Exec{ command = "test ! -e OUT/broken" }
end
"#;
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nweb = { path = \"web\" }\n"),
        ("web/Site.cvl", module),
        (
            "init.cvl",
            r#"
local reload = caravel.core.Exec{ name = "reload", command = "echo x >> OUT/log", on_demand = true }
caravel.web.Site{ name = "a", on_change = reload.run }
"#,
        ),
    ]);
    std::fs::write(p.root("out/broken"), "").unwrap();
    p.apply().fails_with("failed");
    std::fs::remove_file(p.root("out/broken")).unwrap();
    p.apply().ok();
    // The command in the module runs, and so changes, every time.
    assert_eq!(p.out("log"), "x\n");
}

#[test]
fn killed_before_the_reload() {
    let p = Project::new(&[(
        "init.cvl",
        &RELOADS.replace(
            "test ! -e OUT/broken",
            "touch OUT/here; test -e OUT/go || sleep 30",
        ),
    )]);
    let child = start(&p, &["apply", "."]);
    wait_for("command", || p.out_exists("here"));
    send(&child, Signal::SIGKILL);
    end(&p, child);
    std::fs::write(p.root("out/go"), "").unwrap();
    p.apply().ok();
    assert_eq!(p.out("log"), "reload\n");
}

#[test]
fn stopping_starts_nothing_new_and_keeps_the_reload_for_later() {
    let code = RELOADS.replace(
        "test ! -e OUT/broken",
        "touch OUT/here; test -e OUT/go || sleep 30",
    );
    for signal in [Signal::SIGINT, Signal::SIGHUP, Signal::SIGQUIT] {
        let p = Project::new(&[("init.cvl", &code)]);
        let child = start(&p, &["apply", "."]);
        wait_for("command", || p.out_exists("here"));
        send(&child, signal);
        let run = end(&p, child);
        run.fails_with("interrupted");
        assert_eq!(
            run.report["summary"]["skipped"], 1,
            "{signal}: {}",
            run.output
        );
        std::fs::write(p.root("out/go"), "").unwrap();
        p.apply().ok();
        assert_eq!(p.out("log"), "reload\n");
    }
}

/// With `nohup`, as the guide says, a run goes on when the connection drops.
#[test]
fn a_run_with_nohup_goes_on() {
    let code = RELOADS.replace("test ! -e OUT/broken", "touch OUT/here; sleep 0.5");
    let p = Project::new(&[("init.cvl", &code)]);
    let mut command = std::process::Command::new("nohup");
    let caravel = p.command_as("admin", &["apply", "."]);
    command.arg(caravel.get_program()).args(caravel.get_args());
    if let Some(dir) = caravel.get_current_dir() {
        command.current_dir(dir);
    }
    for (name, value) in caravel.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    let child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("command", || p.out_exists("here"));
    send(&child, Signal::SIGHUP);
    end(&p, child).ok();
    assert_eq!(p.out("log"), "reload\n");
}

/// A package manager that takes a while, and notes when it is done.
fn with_packages(p: &Project) {
    let script = |name: &str, code: &str| {
        let path = p.root("bin").join(name);
        std::fs::create_dir_all(p.root("bin")).unwrap();
        let out = p.root("out").display().to_string();
        std::fs::write(&path, format!("#!/bin/sh\n{}", code.replace("OUT", &out))).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    script(
        "apt-get",
        "case \"$*\" in *update) exit;; esac\n\
         touch OUT/started; while [ ! -e OUT/go ]; do sleep 0.05; done; touch OUT/installed\n",
    );
    script(
        "dpkg-query",
        "[ -e OUT/installed ] && echo 'installed|1.0'\n",
    );
    script("apt-mark", "true\n");
    script("apt-cache", "printf 'x:\\n  Candidate: 1.0\\n'\n");
}

const PACKAGE: &str = r#"
local reload = caravel.core.Exec{ name = "reload", command = "echo reload >> OUT/log", on_demand = true }
caravel.core.Package{ name = "x", on_change = reload.run }
caravel.core.File{ path = "OUT/after", content = "1" }
"#;

fn start_with_packages(p: &Project) -> Child {
    let mut command = p.command_as("admin", &["apply", "."]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let path = format!(
        "{}:{}",
        p.root("bin").display(),
        std::env::var("PATH").unwrap()
    );
    command.env("PATH", path);
    command.spawn().unwrap()
}

#[test]
fn a_package_is_installed_to_the_end() {
    let p = Project::new(&[("init.cvl", PACKAGE)]);
    with_packages(&p);
    let child = start_with_packages(&p);
    wait_for("apt-get", || p.out_exists("started"));
    // A lost connection can send more than one, and none of them forces anything.
    send(&child, Signal::SIGINT);
    send(&child, Signal::SIGHUP);
    std::thread::sleep(Duration::from_millis(150));
    send(&child, Signal::SIGHUP);
    std::thread::sleep(Duration::from_millis(150));
    std::fs::write(p.root("out/go"), "").unwrap();
    let run = end(&p, child);
    run.fails_with("waiting for apt-get to finish");
    let lines = "changed: Package x (installed)\nskipped: Exec reload\nfailed: interrupted\n";
    let (_, after) = run.output.split_once('\n').unwrap();
    assert!(after.starts_with(lines), "{}", run.output);
    assert!(!p.out_exists("after") && !p.out_exists("log"));
    let run = end(&p, start_with_packages(&p));
    run.ok();
    assert_eq!(p.out("log"), "reload\n");
}

#[test]
fn asking_twice_stops_even_a_package() {
    let p = Project::new(&[("init.cvl", PACKAGE)]);
    with_packages(&p);
    let child = start_with_packages(&p);
    wait_for("apt-get", || p.out_exists("started"));
    for _ in 0..2 {
        send(&child, Signal::SIGINT);
        std::thread::sleep(Duration::from_millis(150));
    }
    end(&p, child).fails_with("interrupted while running apt-get");
    assert!(!p.out_exists("installed"));
}

#[test]
fn a_second_run_waits_and_a_third_is_refused() {
    let p = Project::new(&[
        (
            "slow.cvl",
            "caravel.core.Exec{ command = \"touch OUT/here; while [ ! -e OUT/go ]; do sleep 0.05; done\" }",
        ),
        (
            "init.cvl",
            "caravel.core.File{ path = \"OUT/second\", content = \"1\" }",
        ),
    ]);
    let first = start(&p, &["apply", "slow.cvl"]);
    wait_for("first run", || p.out_exists("here"));
    let said = p.root("second.txt");
    let start_second = || {
        let mut command = p.command_as("admin", &["apply", "."]);
        command.stdout(Stdio::null());
        command.stderr(std::fs::File::create(&said).unwrap());
        let child = command.spawn().unwrap();
        wait_for("second run", || {
            let text = std::fs::read_to_string(&said).unwrap();
            text.contains("waiting: slow.cvl is being applied (began ")
        });
        child
    };
    let mut second = start_second();
    p.apply()
        .fails_with("another run is waiting; try again later");
    // Checking changes nothing, so it need not wait.
    p.run(&["apply", ".", "--check"]).ok();
    // Whoever waits can stop.
    send(&second, Signal::SIGINT);
    assert!(!second.wait().unwrap().success());
    let mut second = start_second();
    assert!(!p.out_exists("second"));
    std::fs::write(p.root("out/go"), "").unwrap();
    end(&p, first).ok();
    assert!(second.wait().unwrap().success());
    assert!(p.out_exists("second"));
}
