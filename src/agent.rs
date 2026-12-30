//! The agent: applies the manifest of this host again and again.
//!
//! `caravel agent run` only keeps time. It starts `caravel agent once` for each run, so that a run
//! that crashes does not take the agent along, and a new version of Caravel is used at once.
//! Everything it knows is in files in the [state folder](state::dir), which `caravel agent
//! status` reads.

mod memory;
mod once;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

pub use self::memory::{LastRun, Pause, Process, Source, folder, last_run, process};
pub use self::once::{Choice, no_manifest, once};
use crate::command;
use crate::config::{self, Config};
use crate::state::{self, Lock, write};
use crate::time::now;
use crate::upgrade;
use crate::uplink;

/// Its service in systemd.
pub const UNIT: &str = "caravel-agent.service";

/// How often to look whether the settings have changed.
const LOOK: Duration = Duration::from_secs(5);

/// Keep applying until asked to stop.
pub fn run() -> Result<bool> {
    let state = state::dir()?;
    let Some(_alone) = Lock::only(&state, "agent.lock")? else {
        bail!("the agent is running already; see `caravel agent status`");
    };
    let program = std::env::current_exe().context("finding caravel itself")?;
    let installed = identity(&program);
    let mut config = settings(Config::default());
    let mut process = Process {
        pid: std::process::id() as i32,
        version: env!("CARGO_PKG_VERSION").into(),
        started_at: Some(now()),
        next_run_at: None,
    };
    let note = state::file(&state, "agent.json");
    let mut due = Instant::now();
    let mut last_began = None;
    let mut connection = uplink::Connection::default();
    say!("started, version {}", process.version);
    // Being asked to stop is how an agent ends.
    while wait(
        &note,
        &mut process,
        &mut config,
        last_began,
        due,
        |config| connection.tend(&program, arguments("connect"), config.server.is_some()),
    )? {
        let began = Instant::now();
        last_began = Some(began);
        process.next_run_at = None;
        write(&note, &process, 0o644)?;
        match state::going(&state)? {
            // Waiting would only make for more runs than there should be.
            Some(busy) => say!("skipped a run: {busy}"),
            None => {
                if upgrade::is_due(&state, &config) {
                    start(&program, "upgrade")?;
                }
                // Or else the new version begins with a run.
                if identity(&program) == installed && !command::interrupted() {
                    start(&program, "once")?;
                }
            }
        }
        if command::interrupted() {
            break;
        }
        if identity(&program) != installed {
            say!("caravel was updated; starting the new version");
            connection.stop();
            // Only returns if it fails.
            let error = Command::new(&program).args(arguments("run")).exec();
            return Err(error).context("starting the new version");
        }
        config = settings(config);
        // The next turn that is still to come, if a run took longer than the interval.
        let interval = config.interval().as_millis();
        let left = interval - began.elapsed().as_millis() % interval;
        due = Instant::now() + Duration::from_millis(left as u64);
    }
    fs::remove_file(&note).with_context(|| format!("removing {}", note.display()))?;
    say!("stopped");
    Ok(true)
}

/// Wait until the next run is due. Returns whether to go on.
///
/// A new interval counts at once: whoever sets a shorter one should not have to wait for the end of
/// the old one to see it work.
fn wait(
    note: &Path,
    process: &mut Process,
    config: &mut Config,
    last_began: Option<Instant>,
    mut due: Instant,
    mut tend: impl FnMut(&Config),
) -> Result<bool> {
    let left = |due: Instant| due.saturating_duration_since(Instant::now());
    loop {
        process.next_run_at = Some(now() + left(due));
        write(note, process, 0o644)?;
        let interval = config.interval();
        while config.interval() == interval {
            tend(config);
            if left(due).is_zero() {
                return Ok(true);
            }
            if command::pause(left(due).min(LOOK)).is_err() {
                return Ok(false);
            }
            *config = settings(config.clone());
        }
        // The first run does not depend on the interval.
        due = last_began.map_or(due, |began| began + config.interval());
    }
}

/// `agent <what>` with the options that this process was given.
fn arguments(what: &str) -> Vec<OsString> {
    let mut arguments = vec!["agent".into(), what.into()];
    if let Some(chosen) = config::chosen() {
        arguments.extend(["--config".into(), chosen.into()]);
    }
    arguments
}

/// The settings now, or the `last` ones if they cannot be read. The run itself says why.
fn settings(last: Config) -> Config {
    config::read().unwrap_or(last)
}

/// Something that changes when a program is replaced.
fn identity(program: &Path) -> Option<(u64, i64)> {
    let meta = fs::metadata(program).ok()?;
    Some((meta.ino(), meta.mtime()))
}

/// Carry out a run, or something else that the agent does, in a process of its own, and pass on every request to stop.
fn start(program: &Path, what: &str) -> Result<()> {
    let mut run = Command::new(program);
    run.args(arguments(what));
    // Ctrl+C would reach it directly too, and count twice.
    let mut run = run.process_group(0).spawn().context("starting a run")?;
    let pid = Pid::from_raw(run.id() as i32);
    let mut passed_on = 0;
    while run.try_wait()?.is_none() {
        // One at a time, as two at once would arrive as one.
        if command::times_interrupted() > passed_on {
            passed_on += 1;
            let _ = kill(pid, Signal::SIGTERM);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
