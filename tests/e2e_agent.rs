//! The agent: its runs, its settings, code from git, pausing and stopping.

mod common;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{Project, Run};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::Value;

struct Machine(Project);

impl Machine {
    /// One with these settings, where `REPO` is the folder of the project.
    fn new(settings: &str, files: &[(&str, &str)]) -> Self {
        let machine = Self(Project::new(files));
        machine.set(settings);
        machine
    }

    fn set(&self, settings: &str) {
        let state = format!("state_dir = \"{}\"\n", self.0.root("state").display());
        let text = settings.replace("REPO", self.0.root("repo").to_str().unwrap());
        std::fs::write(self.config(), state + &text).unwrap();
    }

    fn config(&self) -> PathBuf {
        self.0.root("config.toml")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.0.command_as("admin", args);
        command.arg("--config").arg(self.config());
        command
    }

    fn run(&self, args: &[&str]) -> Run {
        self.0.finished(self.command(args).output().unwrap())
    }

    fn once(&self) -> Run {
        self.run(&["agent", "once"])
    }

    fn status(&self) -> Value {
        let output = self
            .command(&["agent", "status", "--output", "json"])
            .output();
        serde_json::from_slice(&output.unwrap().stdout).unwrap()
    }

    fn start(&self) -> Child {
        let mut command = self.command(&["agent", "run"]);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().unwrap()
    }

    fn end(&self, agent: Child) -> Run {
        kill(Pid::from_raw(agent.id() as i32), Signal::SIGTERM).unwrap();
        self.0.finished(agent.wait_with_output().unwrap())
    }

    fn git(&self, args: &[&str]) {
        let mut git = Command::new("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@example.org"]);
        let git = git.args(args).current_dir(self.0.root("repo")).output();
        assert!(git.as_ref().unwrap().status.success(), "{git:?}");
    }

    /// Have git ask a port where nothing listens, or the repository again.
    fn unreachable(&self, unreachable: bool) {
        let repo = self.0.root("repo");
        let address = format!(
            "[http]\nproxy =\n[url \"https://127.0.0.1:1/x\"]\ninsteadOf = {}\n",
            repo.display()
        );
        let text = if unreachable { &address } else { "" };
        let home = self.0.home("admin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".gitconfig"), text).unwrap();
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "x"]);
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(20), "no {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

const COUNT: &str = "caravel.core.Exec{ command = \"echo x >> OUT/log\" }";
const EVERY_SECOND: &str = "manifest = \"REPO/init.cvl\"\ninterval = \"1s\"\n";

#[test]
fn once_applies_the_manifest_in_the_settings() {
    let m = Machine::new("", &[("init.cvl", COUNT)]);
    let report = || -> Value {
        let report = std::fs::read(m.0.root("state/report.json")).unwrap();
        serde_json::from_slice(&report).unwrap()
    };
    // That is no failure, and the report still has the facts.
    for nothing in ["", "manifest = \"\""] {
        m.set(nothing);
        m.once().ok().says("nothing to apply; set `manifest` in ");
        assert_eq!(m.status()["last_run"]["status"], "unchanged");
        m.run(&["agent", "status"]).ok().says(", nothing to apply");
        assert_eq!(report()["manifest"], Value::Null);
        assert_eq!(report()["error"], Value::Null);
        assert!(report()["facts"]["os"].is_object());
    }

    m.set("manifest = \"REPO/init.cvl\"");
    m.once().ok();
    assert_eq!(m.0.out("log"), "x\n");
    let status = m.status();
    assert_eq!(status["running"], false);
    assert_eq!(status["last_run"]["status"], "changed");
    assert_eq!(status["last_run"]["summary"]["changed"], 1);
    assert_eq!(report()["mode"], "apply");
    assert_eq!(report()["summary"]["changed"], 1);
    assert!(
        m.run(&["agent", "status"])
            .ok()
            .output
            .contains("1 changed")
    );
}

#[test]
fn settings_with_a_mistake_apply_nothing() {
    let m = Machine::new("", &[("init.cvl", COUNT)]);
    for (settings, error) in [
        (
            "manifest = \"init.cvl\"",
            "manifest must be an absolute path",
        ),
        (
            "manifest = \"/x\"\n[source]\ngit = \"/r\"",
            "manifest must be a path in the repository",
        ),
        (
            "manifest = \"REPO/init.cvl\"\nintervall = \"1h\"",
            "unknown field `intervall`",
        ),
        (
            "manifest = \"REPO/init.cvl\"\ninterval = \"1 h\"",
            "is not a length of time",
        ),
        ("[source]\ngit = \"http://example.org/x\"", "not encrypted"),
    ] {
        m.set(settings);
        m.once().fails_with(error);
        let report = std::fs::read_to_string(m.0.root("state/report.json")).unwrap();
        let report: Value = serde_json::from_str(&report).unwrap();
        assert!(
            report["error"].as_str().unwrap().contains(error),
            "{report}"
        );
        assert!(report["facts"]["os"].is_object());
        std::fs::remove_file(m.0.root("state/report.json")).unwrap();
        let status = m.status();
        assert!(
            status["last_run"]["error"]
                .as_str()
                .unwrap()
                .contains(error),
            "{status}"
        );
        // Trying it by hand leaves no trace.
        m.run(&["agent", "once", "--check"]).fails_with(error);
        assert!(!m.0.root("state/report.json").exists());
        assert!(!m.0.out_exists("log"));
        assert!(
            m.run(&["apply", "init.cvl"])
                .fails_with(error)
                .output
                .contains("config.toml")
        );
    }
    m.set("manifest = \"REPO/none.cvl\"");
    m.once().fails_with("none.cvl");
    assert_eq!(m.status()["last_run"]["status"], "failed");
    let status = m.run(&["agent", "status"]);
    status.ok().says(", failed: there is no /");
    let report = std::fs::read_to_string(m.0.root("state/report.json")).unwrap();
    assert!(report.contains("\"error\": \"there is no /"), "{report}");
}

#[test]
fn a_manifest_that_every_user_can_write_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let m = Machine::new("manifest = \"REPO/init.cvl\"", &[("init.cvl", COUNT)]);
    let mode = |name: &str, mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(m.0.root(name), mode).unwrap();
    };
    mode("repo/init.cvl", 0o666);
    m.once()
        .fails_with("init.cvl, and so what Caravel does; take that right away with `chmod o-w");
    assert!(!m.0.out_exists("log"));
    assert_eq!(m.status()["last_run"]["status"], "failed");
    // Whoever can write to the folder can put another file there, unless it is like /tmp.
    mode("repo/init.cvl", 0o644);
    mode("repo", 0o777);
    m.once().fails_with("every user can change");
    mode("repo", 0o1777);
    m.once().ok();
    mode("repo", 0o755);
    // The same is true for all that the manifest uses.
    let code = r#"
require("a")
local text = caravel.read("b.txt")
caravel.core.File{ path = "OUT/x", template = "c.tmpl" }
caravel.core.File{ path = "OUT/y", source = "d.txt" }
caravel.m.Show{ file = "e.txt" }
"#;
    for (file, text) in [
        ("a.cvl", "return {}"),
        ("b.txt", ""),
        ("c.tmpl", ""),
        ("d.txt", ""),
        // A module may read it by itself, as one in Rust does.
        ("e.txt", ""),
        ("Caravel.toml", "[dependencies]\nm = { path = \"m\" }"),
        (
            "m/Show.cvl",
            "--- Shows a file.\nexport type Params = {\n  --- The file.\n  file: Path,\n}\nreturn function(p: Params)\n  caravel.core.Exec{ command = `cat {p.file}` }\nend\n",
        ),
    ] {
        m.0.write(file, text);
    }
    m.0.write("init.cvl", code);
    m.once().ok();
    for file in ["a.cvl", "b.txt", "c.tmpl", "d.txt", "e.txt", "Caravel.toml"] {
        mode(&format!("repo/{file}"), 0o666);
        m.once()
            .fails_with("every user can change")
            .fails_with(file);
        mode(&format!("repo/{file}"), 0o644);
    }
    m.once().ok();
    // Nor does it follow settings that anyone can change, as those say what to apply.
    let file = m.config();
    let settings = |mode| {
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap()
    };
    settings(0o666);
    m.once()
        .fails_with("config.toml, and so what Caravel does; take that right away with `chmod o-w");
    settings(0o644);
    m.once().ok();
    mode("repo", 0o755);
    m.once().ok();
}

#[test]
fn a_paused_agent_only_checks() {
    let m = Machine::new("manifest = \"REPO/init.cvl\"", &[("init.cvl", COUNT)]);
    let paused = m.run(&["agent", "pause", "--for", "2h", "testing nginx"]);
    paused.ok().says("paused until ");
    m.once().ok().says("would change");
    assert!(!m.0.out_exists("log"));
    let status = m.status();
    assert_eq!(status["paused"]["reason"], "testing nginx");
    assert_eq!(status["last_run"]["mode"], "check");
    // It is about the agent, not about people.
    m.run(&["apply", "init.cvl"]).ok();
    assert_eq!(m.0.out("log"), "x\n");

    m.run(&["agent", "pause"]).ok();
    assert_eq!(m.status()["paused"]["until"], Value::Null);
    m.run(&["agent", "resume"]).ok().says("resumed");
    assert!(
        m.run(&["agent", "resume"])
            .ok()
            .output
            .contains("was not paused")
    );
    m.once().ok();
    assert_eq!(m.0.out("log"), "x\nx\n");

    m.run(&["agent", "pause", "--for", "1s"]).ok();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(m.status()["paused"], Value::Null);
    m.run(&["agent", "pause", "--for", "soon"])
        .fails_with("not a length of time");
}

#[test]
fn code_from_git_and_without_it() {
    let source = "manifest = \"hosts/a.cvl\"\n[source]\ngit = \"REPO\"\n";
    let manifest = "caravel.core.File{ path = \"OUT/f\", content = require(\"data/x\") }";
    let m = Machine::new(
        source,
        &[
            ("Caravel.toml", ""),
            ("hosts/a.cvl", manifest),
            ("data/x.cvl", "return \"1\""),
        ],
    );
    m.git(&["init", "-q", "-b", "main"]);
    m.commit();
    m.once().ok();
    assert_eq!(m.0.out("f"), "1");
    m.0.write("data/x.cvl", "return \"2\"");
    m.once().ok();
    assert_eq!(m.0.out("f"), "1", "not committed yet");
    m.commit();
    m.once().ok();
    assert_eq!(m.0.out("f"), "2");
    let kept = std::fs::read_dir(m.0.root("state/project"))
        .unwrap()
        .count();
    assert_eq!(kept, 1);
    let status = m.status();
    assert_eq!(status["last_run"]["offline"], false);
    let repo = m.0.root("repo").display().to_string();
    assert_eq!(status["source"]["git"], *repo);
    assert_eq!(status["source"], status["last_run"]["source"]);
    let commit = status["last_run"]["commit"].as_str().unwrap()[..7].to_string();
    let shown = format!("source: {repo}, main ({commit})\n");
    let runs = m.run(&["reports", "--output", "json"]);
    let runs: serde_json::Value = serde_json::from_str(&runs.ok().output).unwrap();
    assert_eq!(runs[0]["commit"], status["last_run"]["commit"]);
    m.run(&["agent", "status"]).ok().says(&shown);

    // Unreachable: the last code goes on being enforced.
    m.unreachable(true);
    std::fs::write(m.0.root("out/f"), "changed by hand").unwrap();
    let run = m.once();
    run.ok()
        .says("using the last code that was downloaded: main (");
    assert_eq!(m.0.out("f"), "2");
    let last = &m.status()["last_run"];
    assert_eq!(last["offline"], true);
    assert_eq!(last["refused"], Value::Null);
    let status = m.run(&["agent", "status"]);
    status.ok().says("; git could not be reached, so there");
    // But not that of another branch.
    m.set(&format!("{source}branch = \"other\"\n"));
    m.once().fails_with("git ls-remote failed");
    let status = m.run(&["agent", "status"]);
    status.ok().says(", failed: git ls-remote failed");
    status.says(", other\n");
    m.unreachable(false);
    m.once().fails_with("has no branch other");
    m.set(&source.replace("hosts/a.cvl", "../a.cvl"));
    m.once().fails_with("must be a path below");
}

/// The last code is applied, but the run counts as failed, as nothing new arrives any more.
#[test]
fn a_repository_that_is_gone_is_a_failure_with_the_last_code() {
    let manifest =
        |more: &str| format!("caravel.core.File{{ path = \"OUT/f\", content = \"1\" }}\n{more}\n");
    let m = Machine::new(SOURCE, &[("Caravel.toml", ""), ("init.cvl", &manifest(""))]);
    m.git(&["init", "-q", "-b", "main"]);
    m.commit();
    let (repo, away) = (m.0.root("repo"), m.0.root("away"));
    let gone = |gone: bool| {
        if gone {
            std::fs::rename(&repo, &away).unwrap();
            std::fs::create_dir(&repo).unwrap();
        } else {
            std::fs::remove_dir(&repo).unwrap();
            std::fs::rename(&away, &repo).unwrap();
        }
    };
    let why = format!(
        "git ls-remote failed: fatal: '{}' does not appear to be a git repository",
        repo.display()
    );
    let report = || -> Value {
        serde_json::from_slice(&std::fs::read(m.0.root("state/report.json")).unwrap()).unwrap()
    };

    // Without earlier code, nothing can be applied.
    gone(true);
    let run = m.once();
    run.fails_with(&why);
    assert!(!run.output.contains("using the last code"));
    assert_eq!(m.status()["last_run"]["refused"], Value::Null);
    gone(false);
    m.once().ok();
    let commit = m.status()["last_run"]["commit"].clone();

    gone(true);
    std::fs::write(m.0.root("out/f"), "changed by hand").unwrap();
    // A check fails too, and leaves no trace.
    let before = m.status();
    let run = m.run(&["agent", "once", "--check"]);
    run.fails_with(&format!("failed: {why}\n1 resource: 1 would change"));
    assert_eq!(m.status(), before);
    // There is no last code of another branch.
    let run = m.run(&TRY);
    run.fails_with(&why);
    assert!(!run.output.contains("using the last code"));
    assert_eq!(m.status(), before);

    let run = m.once();
    run.fails_with("using the last code that was downloaded: main (");
    run.says(&format!("failed: {why}\n1 resource: 1 changed"));
    assert_eq!(m.0.out("f"), "1");
    let (last, written) = (&m.status()["last_run"], report());
    assert_eq!(last["refused"], *why);
    assert_eq!(last["offline"], false);
    assert_eq!(last["commit"], commit);
    assert_eq!(written["commit"], commit);
    assert_eq!(written["error"], *why);
    assert_eq!(written["status"], "failed");
    assert_eq!(written["summary"]["changed"], 1);
    let status = m.run(&["agent", "status"]);
    status.ok().says(&format!(", 1 changed, failed: {why}\n"));
    status.says("; git did not give the code, so there may be newer code\n");
    m.run(&["reports"]).ok().says("failed");

    // A manifest that is not in the last code.
    m.set(&SOURCE.replace("init.cvl", "none.cvl"));
    m.once().fails_with("none.cvl");
    let error = report()["error"].as_str().unwrap().to_string();
    assert!(error.starts_with(&format!("{why}\n")), "{error}");
    assert!(error.contains("none.cvl"), "{error}");
    let status = m.run(&["agent", "status"]);
    status.ok().says("none.cvl");
    status.says(&format!("; {why}\n"));

    // Both fail.
    m.set(SOURCE);
    gone(false);
    m.0.write("init.cvl", &manifest("error(\"my mistake\")"));
    m.commit();
    m.once().fails_with("my mistake");
    gone(true);
    let run = m.once();
    run.fails_with(&why);
    run.says("my mistake");
    let error = report()["error"].as_str().unwrap().to_string();
    assert!(error.starts_with(&format!("{why}\n")), "{error}");
    assert!(error.contains("my mistake"), "{error}");
    let status = m.run(&["agent", "status"]);
    status.ok().says(&format!(
        ", 0 changed, failed: {why}; the manifest failed too, and `sudo caravel reports` says why\n"
    ));
    assert!(!status.output.contains("my mistake"), "{}", status.output);

    gone(false);
    m.0.write("init.cvl", &manifest(""));
    m.commit();
    m.once().ok();
    assert_eq!(m.status()["last_run"]["refused"], Value::Null);
}

const SOURCE: &str = "manifest = \"init.cvl\"\n[source]\ngit = \"REPO\"\n";

/// A repository whose branch `new-page` has a page and a reload that `main` does not have.
fn with_branch() -> Machine {
    let page = |text: &str| {
        format!(
            "local log = caravel.core.Exec{{ command = \"echo {text} >> OUT/log\", on_demand = true }}\ncaravel.core.File{{ path = \"OUT/page\", content = \"{text}\\n\", on_change = log.run }}"
        )
    };
    let m = Machine::new(SOURCE, &[("Caravel.toml", ""), ("init.cvl", &page("old"))]);
    m.git(&["init", "-q", "-b", "main"]);
    m.commit();
    m.git(&["checkout", "-qb", "new-page"]);
    m.0.write("init.cvl", &page("new"));
    m.commit();
    m.git(&["checkout", "-q", "main"]);
    m
}

const TRY: [&str; 4] = ["agent", "once", "--branch", "new-page"];

#[test]
fn a_branch_can_be_tried_once() {
    let m = with_branch();
    m.once().ok();
    assert_eq!(m.0.out("page"), "old\n");
    let before = m.status();
    let report = || std::fs::read_to_string(m.0.root("state/report.json")).unwrap();
    let reported = report();

    // Looking leaves no trace, and works while the agent is paused.
    m.run(&["agent", "pause"]).ok();
    let look = [&TRY[..], &["--check", "--diff"]].concat();
    let run = m.run(&look);
    run.ok().says("using branch new-page (");
    run.says(") for this run only; the settings stay on main\n");
    run.says("\n-old\n+new\nwould change: File ");
    assert!(!run.output.contains("paused"), "{}", run.output);
    m.run(&["agent", "once", "--check"])
        .ok()
        .says("0 would change");
    m.run(&["agent", "resume"]).ok();
    assert_eq!(m.0.out("page"), "old\n");
    assert_eq!(m.status(), before);
    assert_eq!(report(), reported);

    // Neither does a branch that is not there.
    let run = m.run(&["agent", "once", "--branch", "nwe-page"]);
    run.fails_with(" has no branch nwe-page");
    assert_eq!(m.status(), before);

    m.run(&TRY).ok().says("the settings stay on main");
    assert_eq!(m.0.out("page"), "new\n");
    let status = m.status();
    assert_eq!(status["source"]["branch"], "main");
    assert_eq!(status["last_run"]["source"]["branch"], "new-page");
    assert_ne!(status["last_run"]["commit"], before["last_run"]["commit"]);
    assert_ne!(report(), reported);
    let commit = status["last_run"]["commit"].as_str().unwrap()[..7].to_string();
    let shown = m.run(&["agent", "status"]);
    shown.ok().says(", main\n");
    shown.says(&format!(
        ", branch new-page ({commit}), 2 changed, 1 unchanged\n"
    ));

    // The next run is as always, also without git: its code is still there.
    m.unreachable(true);
    m.run(&TRY).fails_with("git ls-remote failed");
    m.once().ok().says("using the last code");
    assert_eq!(m.0.out("page"), "old\n");
    m.unreachable(false);
    m.once().ok();
    let kept = std::fs::read_dir(m.0.root("state/project"))
        .unwrap()
        .count();
    assert_eq!(kept, 1);

    // The branch in the settings is nothing special.
    let run = m.run(&["agent", "once", "--branch", "main"]);
    assert!(!run.ok().output.contains("only"), "{}", run.output);
    m.set("manifest = \"REPO/init.cvl\"");
    m.run(&TRY).fails_with("--branch needs a [source]");
}

/// What the branch changed is not reloaded yet, so the next run has to.
#[test]
fn a_reload_that_a_tried_branch_did_not_get_to_is_done_by_the_next_run() {
    let m = with_branch();
    m.once().ok();
    assert_eq!(m.0.out("log"), "old\n");
    m.git(&["checkout", "-q", "new-page"]);
    let code = m.0.read("init.cvl");
    m.0.write(
        "init.cvl",
        &(code + "\ncaravel.core.Exec{ command = \"false\" }"),
    );
    m.commit();
    m.git(&["checkout", "-q", "main"]);
    m.run(&TRY).fails_with("Exec false");
    let status = m.run(&["agent", "status"]);
    status.ok().says(", branch new-page (");
    status.says("1 skipped");
    // Someone puts the page back, so that nothing seems to have changed.
    std::fs::write(m.0.root("out/page"), "old\n").unwrap();
    m.once().ok();
    assert_eq!(m.0.out("log"), "old\nold\n");
}

#[test]
fn another_branch_in_the_settings_counts_at_the_next_run() {
    let m = with_branch();
    let every_second = SOURCE.replace("[source]", "interval = \"1s\"\n[source]");
    m.set(&every_second);
    let agent = m.start();
    wait_for("first run", || m.0.out_exists("page"));
    m.set(&format!("{every_second}branch = \"new-page\"\n"));
    wait_for("new page", || m.0.out("page") == "new\n");

    // Merged and deleted. The last code does not go on as if nothing happened.
    m.git(&["branch", "-qD", "new-page"]);
    wait_for("failure", || m.status()["last_run"]["status"] == "failed");
    let status = m.run(&["agent", "status"]);
    status.ok().says(", new-page\nlast run: ");
    let repo = m.0.root("repo");
    status.says(&format!(
        ", failed: {} has no branch new-page\n",
        repo.display()
    ));
    m.set(&every_second);
    wait_for("old page", || m.0.out("page") == "old\n");
    m.end(agent).ok();
}

#[test]
fn it_runs_again_and_again_and_reads_the_settings_each_time() {
    let m = Machine::new(
        EVERY_SECOND,
        &[
            ("init.cvl", COUNT),
            (
                "other.cvl",
                "caravel.core.File{ path = \"OUT/other\", content = \"1\" }",
            ),
        ],
    );
    let agent = m.start();
    wait_for("second run", || {
        m.0.out_exists("log") && m.0.out("log").len() >= 4
    });
    let status = m.status();
    assert_eq!(status["running"], true);
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(status["interval_seconds"], 1);
    m.run(&["agent", "run"])
        .fails_with("the agent is running already");

    // A mistake stops the runs, not the agent.
    m.set("manifest = 1\n");
    wait_for("the failure", || {
        m.status()["last_run"]["status"] == "failed"
    });
    m.set(&EVERY_SECOND.replace("init", "other"));
    wait_for("other manifest", || m.0.out_exists("other"));
    let run = m.end(agent);
    assert!(run.ok().output.contains("\nstopped\n"), "{}", run.output);
    assert_eq!(m.status()["running"], false);
}

#[test]
fn the_interval_begins_when_a_run_has_ended() {
    let stamp = "date +%s%N >> OUT/log";
    let slow = format!("caravel.core.Exec{{ command = \"{stamp}; sleep 1.5; {stamp}\" }}");
    let settings = EVERY_SECOND.replace("1s", "2s");
    let m = Machine::new(&settings, &[("init.cvl", &slow)]);
    let agent = m.start();
    wait_for("second run", || {
        m.0.out_exists("log") && m.0.out("log").lines().count() >= 3
    });
    let times = m.0.out("log");
    let times: Vec<u64> = times.lines().map(|line| line.parse().unwrap()).collect();
    let between = Duration::from_nanos(times[2] - times[1]);
    assert!(between >= Duration::from_secs(2), "{between:?}");
    m.end(agent);
}

#[test]
fn a_shorter_interval_counts_at_once() {
    let hourly = EVERY_SECOND.replace("1s", "1h");
    let m = Machine::new(&hourly, &[("init.cvl", COUNT)]);
    let agent = m.start();
    wait_for("first run", || m.status()["last_run"] != Value::Null);
    assert_eq!(m.0.out("log"), "x\n");
    m.set(EVERY_SECOND);
    wait_for("second run", || m.0.out("log").len() >= 4);
    m.end(agent).ok();
}

#[test]
fn it_skips_a_run_while_someone_else_applies() {
    let slow = "caravel.core.Exec{ command = \"touch OUT/here; while [ ! -e OUT/go ]; do sleep 0.05; done\" }";
    let m = Machine::new(EVERY_SECOND, &[("init.cvl", COUNT), ("slow.cvl", slow)]);
    let person = m
        .command(&["apply", "slow.cvl"])
        .stdout(Stdio::null())
        .spawn();
    wait_for("run by hand", || m.0.out_exists("here"));
    let agent = m.start();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!m.0.out_exists("log"));
    std::fs::write(m.0.root("out/go"), "").unwrap();
    person.unwrap().wait().unwrap();
    wait_for("run after it", || m.0.out_exists("log"));
    m.end(agent)
        .ok()
        .says("skipped a run: slow.cvl is being applied");
}

#[test]
fn stopping_the_agent_stops_its_run_in_an_orderly_way() {
    let code = "caravel.core.Exec{ command = \"touch OUT/here; sleep 30\" }\ncaravel.core.File{ path = \"OUT/after\", content = \"\" }";
    let m = Machine::new(EVERY_SECOND, &[("init.cvl", code)]);
    let agent = m.start();
    wait_for("run", || m.0.out_exists("here"));
    assert!(
        m.run(&["agent", "status"])
            .ok()
            .output
            .contains("next run: going on now")
    );
    let run = m.end(agent);
    run.ok().says("interrupted");
    assert!(!m.0.out_exists("after"));
    assert_eq!(m.status()["last_run"]["status"], "failed");
}

#[test]
fn a_new_version_takes_over() {
    let m = Machine::new(EVERY_SECOND, &[("init.cvl", COUNT)]);
    // With `cp`, as a file that this process wrote cannot be run while another test starts a program.
    let copy = |to: &PathBuf| {
        let mut cp = Command::new("cp");
        let status = cp.arg(env!("CARGO_BIN_EXE_caravel")).arg(to).status();
        assert!(status.unwrap().success());
    };
    let program = m.0.root("caravel");
    copy(&program);
    let mut command = Command::new(&program);
    command.args(["agent", "run", "--config"]).arg(m.config());
    let agent = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("run", || m.0.out_exists("log"));
    let new = m.0.root("caravel.new");
    copy(&new);
    std::fs::rename(&new, &program).unwrap();
    let before = m.0.out("log").len();
    wait_for("runs after it", || m.0.out("log").len() >= before + 4);
    let run = m.end(agent);
    assert_eq!(
        run.ok().output.matches("started, version").count(),
        2,
        "{}",
        run.output
    );
}

#[test]
fn facts_say_what_the_agent_applies() {
    let m = Machine::new(
        "",
        &[(
            "init.cvl",
            "print(facts.caravel.manifest, facts.caravel.version)",
        )],
    );
    let version = env!("CARGO_PKG_VERSION");
    let printed = |m: &Machine| {
        let run = m.run(&["apply", "init.cvl"]);
        let (_, after) = run.ok().output.split_once('\n').unwrap();
        after.to_string()
    };
    assert!(
        printed(&m).starts_with(&format!("nil\t{version}\n")),
        "{}",
        printed(&m)
    );
    // Even when something else is applied by hand.
    m.set("manifest = \"/srv/web.cvl\"");
    assert!(printed(&m).starts_with(&format!("/srv/web.cvl\t{version}\n")));
    let shown = m.run(&["facts", "caravel.manifest"]);
    assert_eq!(shown.ok().output, "/srv/web.cvl\n");
    m.0.write("init.cvl", "print(facts.caravel.manifset)");
    m.run(&["apply", "init.cvl"])
        .fails_with("has no 'manifset'");
}

#[test]
fn the_status_shows_a_failure_that_the_manifest_dealt_with() {
    let code = r#"
caravel.try{
  run = function() caravel.core.Exec{ name = "optional", command = "false" } end,
  always = function() end,
  go_on = true,
}
"#;
    let machine = Machine::new("manifest = \"REPO/init.cvl\"\n", &[("init.cvl", code)]);
    machine.once().ok();
    machine
        .run(&["agent", "status"])
        .says("0 changed, 1 failed (handled)");
}

#[test]
fn the_events_of_a_project_run_with_the_agent_too() {
    let machine = Machine::new(
        "manifest = \"REPO/site.cvl\"\n",
        &[
            ("Caravel.toml", "[events]\non_failure = [\"fail.cvl\"]\n"),
            (
                "fail.cvl",
                r#"caravel.core.File{ path = "OUT/fail", content = caravel.failure.message }"#,
            ),
        ],
    );
    // There is no such manifest, and the status says so as before.
    machine.once().fails_with("there is no ");
    assert!(machine.0.out("fail").starts_with("there is no "));
    machine
        .run(&["agent", "status"])
        .says("failed: there is no ");
    machine
        .0
        .write("site.cvl", r#"caravel.core.Exec{ command = "false" }"#);
    machine.once().fails_with("failed: Exec false");
    assert!(
        machine
            .0
            .out("fail")
            .starts_with("Exec false at site.cvl:1")
    );
    // They run as the same user as the manifest.
    let open = std::os::unix::fs::PermissionsExt::from_mode(0o666);
    std::fs::set_permissions(machine.0.root("repo/fail.cvl"), open).unwrap();
    machine.once().fails_with("every user can change");
}
