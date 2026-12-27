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
        // Not even the folder for its state is known.
        m.once().fails_with(error);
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
    let kept = std::fs::read_dir(m.0.root("state/code")).unwrap().count();
    assert_eq!(kept, 1);
    let status = m.status();
    assert_eq!(status["last_run"]["offline"], false);
    let repo = m.0.root("repo").display().to_string();
    assert_eq!(status["source"]["git"], *repo);
    assert_eq!(status["source"], status["last_run"]["source"]);
    let commit = status["last_run"]["commit"].as_str().unwrap()[..7].to_string();
    let shown = format!("source: {repo}, main ({commit})\n");
    m.run(&["agent", "status"]).ok().says(&shown);

    // Unreachable: the last code goes on being enforced.
    let (repo, away) = (m.0.root("repo"), m.0.root("away"));
    std::fs::rename(&repo, &away).unwrap();
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(m.0.root("out/f"), "changed by hand").unwrap();
    let run = m.once();
    assert!(
        run.ok()
            .output
            .contains("using the last code that was downloaded: main ("),
        "{}",
        run.output
    );
    assert_eq!(m.0.out("f"), "2");
    assert_eq!(m.status()["last_run"]["offline"], true);
    assert!(
        m.run(&["agent", "status"])
            .output
            .contains("git could not be reached")
    );
    // But not that of another branch.
    m.set(&format!("{source}branch = \"other\"\n"));
    m.once().fails_with("git ls-remote failed");
    let status = m.run(&["agent", "status"]);
    status.ok().says(", failed: git ls-remote failed");
    status.says(", other\n");
    std::fs::remove_dir(&repo).unwrap();
    std::fs::rename(&away, &repo).unwrap();
    m.once().fails_with("has no branch other");
    m.set(&source.replace("hosts/a.cvl", "../a.cvl"));
    m.once().fails_with("must be a path below");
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
    std::thread::sleep(Duration::from_millis(300));
    m.set(&EVERY_SECOND.replace("init", "other"));
    wait_for("other manifest", || m.0.out_exists("other"));
    let run = m.end(agent);
    assert!(run.ok().output.ends_with("stopped\n"), "{}", run.output);
    assert_eq!(m.status()["running"], false);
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
    let printed = |m: &Machine| m.run(&["apply", "init.cvl"]).ok().output.clone();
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
