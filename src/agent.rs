//! The agent: applies the manifest of this host again and again.
//!
//! `caravel agent run` only keeps time. It starts `caravel agent once` for each run, so that a run
//! that crashes does not take the agent along, and a new version of Caravel is used at once.
//! Everything it knows is in files in the [state folder](state::dir), which `caravel agent
//! status` reads.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::command;
use crate::config::{self, Config};
use crate::engine::{self, Options};
use crate::module::git::{Locked, Pin, without_password};
use crate::output;
use crate::project::inside;
use crate::report::{Mode, Report, Status, Summary};
use crate::state::{self, Lock, readable};

/// Its service in systemd.
pub const UNIT: &str = "caravel-agent.service";

/// How often to look whether the settings have changed.
const LOOK: Duration = Duration::from_secs(5);

/// What the process that keeps time is up to.
#[derive(Serialize, Deserialize, Default)]
pub struct Process {
    pid: i32,
    pub version: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_run_at: Option<OffsetDateTime>,
}

impl Process {
    /// Anyone can ask this, unlike whether `agent.lock` is taken.
    fn is_alive(&self) -> bool {
        // Another program may have the number since, such as after a power cut.
        let name = fs::read_to_string(format!("/proc/{}/comm", self.pid));
        let exists = kill(Pid::from_raw(self.pid), None) != Err(Errno::ESRCH);
        exists
            && self.pid > 0
            && name.map_or(cfg!(not(target_os = "linux")), |n| n.trim() == "caravel")
    }
}

/// A branch in git, as everyone may see it: the address holds no password.
#[derive(Serialize, Deserialize, PartialEq)]
pub struct Source {
    pub git: String,
    pub branch: String,
}

impl Source {
    pub fn of(pin: &Pin) -> Self {
        Self {
            git: without_password(&pin.git, &pin.git),
            branch: pin.version.to_string(),
        }
    }
}

/// The last run that the agent, or `caravel agent once`, carried out.
#[derive(Serialize, Deserialize)]
pub struct LastRun {
    #[serde(with = "time::serde::rfc3339")]
    pub finished_at: OffsetDateTime,
    /// `None` if there was nothing to apply.
    pub manifest: Option<PathBuf>,
    /// Where the code came from, if that is git.
    pub source: Option<Source>,
    /// The commit that was applied. `None` if the code did not come from git, or not at all.
    pub commit: Option<String>,
    /// Whether it used the last code it had, as it could not ask for newer.
    pub offline: bool,
    pub mode: Mode,
    pub status: Status,
    /// Why it could not begin, for example as there is no such manifest.
    pub error: Option<String>,
    pub summary: Summary,
}

/// Someone wants the agent to change nothing for now.
#[derive(Serialize, Deserialize)]
pub struct Pause {
    pub reason: Option<String>,
    /// `None` until someone resumes it.
    #[serde(with = "time::serde::rfc3339::option")]
    pub until: Option<OffsetDateTime>,
}

impl Pause {
    /// The one that is in force now.
    pub fn read(state: &Path) -> Result<Option<Self>> {
        let pause: Option<Self> = read(&state.join("pause.json"))?;
        Ok(pause.filter(|p| {
            p.until
                .is_none_or(|until| until > OffsetDateTime::now_utc())
        }))
    }

    pub fn write(&self, state: &Path) -> Result<()> {
        write(&state.join("pause.json"), self, 0o644).context("to pause the agent, use sudo")
    }

    /// Whether there was one.
    pub fn end(state: &Path) -> Result<bool> {
        let was = Self::read(state)?.is_some();
        match fs::remove_file(state.join("pause.json")) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                Err(e).context("to resume the agent, use sudo")
            }
            _ => Ok(was),
        }
    }
}

/// Such as `paused until 14:05: testing nginx`.
impl std::fmt::Display for Pause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.until {
            Some(until) => write!(f, "paused until {}", readable(until))?,
            None => write!(f, "paused until `caravel agent resume`")?,
        }
        match &self.reason {
            Some(reason) => write!(f, ": {reason}"),
            None => Ok(()),
        }
    }
}

/// A file of the agent's, or `None` if there is none.
pub fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let value = serde_json::from_slice(&text);
    value.with_context(|| format!("reading {}", path.display()))
}

/// What everyone may read holds no messages of commands. Those are in the report.
fn write(path: &Path, value: &impl Serialize, mode: u32) -> Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    }
    output::write_file(path, &serde_json::to_vec_pretty(value)?, mode)
}

/// The folder with the agent's files. The agent is root's, also when someone else asks about it.
pub fn folder() -> Result<PathBuf> {
    let system = Path::new(state::SYSTEM);
    let files = ["agent.json", "last-run.json", "pause.json"];
    match config::read() {
        Ok(config)
            if config.state_dir.is_some() || !files.iter().any(|f| system.join(f).exists()) =>
        {
            state::dir()
        }
        // The status is of most use when the settings hold a mistake.
        _ => Ok(system.into()),
    }
}

/// The agent that is running, if there is one.
pub fn process(state: &Path) -> Result<Option<Process>> {
    let process: Option<Process> = read(&state.join("agent.json"))?;
    Ok(process.filter(Process::is_alive))
}

pub fn last_run(state: &Path) -> Result<Option<LastRun>> {
    read(&state.join("last-run.json"))
}

/// The code to run: a folder, with the commit it is from if it comes from git.
struct Code {
    folder: PathBuf,
    locked: Locked,
    offline: bool,
}

/// Get the code from git, or what was downloaded last if that does not work.
fn download(state: &Path, pin: &Pin) -> Result<Code> {
    let (all, note) = (state.join("code"), state.join("code.json"));
    let newest = pin.clone().resolve().and_then(|locked| {
        let folder = locked.folder_in(&all)?;
        Ok((folder, locked))
    });
    match newest {
        Ok((folder, locked)) => {
            // The address may hold a password.
            write(&note, &locked, 0o600)?;
            // Only the last one is of use.
            for entry in fs::read_dir(&all)? {
                let path = entry?.path();
                if path != folder {
                    fs::remove_dir_all(&path)
                        .with_context(|| format!("removing {}", path.display()))?;
                }
            }
            Ok(Code {
                folder,
                locked,
                offline: false,
            })
        }
        Err(e) => {
            let last: Option<Locked> = read(&note)?;
            let last = last.filter(|last| last.pin == *pin && !command::interrupted());
            let Some(locked) = last.filter(|last| all.join(&last.commit).is_dir()) else {
                return Err(e);
            };
            complain!("{} {e:#}", output::warning());
            complain!("using the last code that was downloaded: {locked}");
            Ok(Code {
                folder: locked.folder_in(&all)?,
                locked,
                offline: true,
            })
        }
    }
}

/// One run with the settings of this machine. Returns whether it went well.
///
/// There is always a report, also if there was nothing to apply or the run could not begin.
pub fn once() -> Result<bool> {
    let state = state::dir()?;
    let _lock = Lock::take(&state, "the agent is applying its manifest")?;
    // Read after waiting for other runs, so that these are as they are now.
    let config = config::read()?;
    let pause = Pause::read(&state)?;
    let check = pause.is_some();
    let mut last = LastRun {
        finished_at: now(),
        manifest: config.manifest.clone(),
        source: None,
        commit: None,
        offline: false,
        mode: if check { Mode::Check } else { Mode::Apply },
        status: Status::Failed,
        error: None,
        summary: Summary::default(),
    };
    if let Some(pause) = &pause {
        say!("{pause}");
    }
    let empty = || engine::empty_report(&engine::gather(&[config.facts_dir()], None)?, check);
    let (report, error) = match &config.manifest {
        Some(manifest) => match attempt(&state, &config, manifest, check, &mut last) {
            Ok(report) => {
                report.print_summary();
                (report, None)
            }
            Err(e) => {
                let text = format!("{e:#}");
                // Everyone may read this one, and it is shown on one line.
                let address = config.source.as_ref().map(|s| s.pin()).transpose()?;
                let address = address.map(|pin| pin.git).unwrap_or_default();
                let line = text.lines().next().unwrap_or_default();
                last.error = Some(without_password(line, &address));
                let mut report = empty()?;
                report.error = Some(text);
                report.finish();
                (report, Some(e))
            }
        },
        None => {
            say!("nothing to apply; {}", no_manifest());
            (empty()?, None)
        }
    };
    report.write(&state.join("report.json"))?;
    last.finished_at = now();
    last.status = report.status;
    last.summary = report.summary.clone();
    write(&state.join("last-run.json"), &last, 0o644)?;
    match error {
        Some(e) => Err(e),
        None => Ok(report.succeeded()),
    }
}

/// Get the code and apply it. `last` is told where it came from.
fn attempt(
    state: &Path,
    config: &Config,
    manifest: &Path,
    check: bool,
    last: &mut LastRun,
) -> Result<Report> {
    let path = match &config.source {
        Some(source) => {
            let pin = source.pin()?;
            last.source = Some(Source::of(&pin));
            let code = download(state, &pin)?;
            last.commit = Some(code.locked.commit);
            last.offline = code.offline;
            let base = code.folder.canonicalize()?;
            inside(&base, manifest).with_context(|| format!("manifest {}", manifest.display()))?
        }
        None if !manifest.exists() => bail!("there is no {}", manifest.display()),
        None => manifest.into(),
    };
    let options = Options {
        check,
        facts_dirs: vec![config.facts_dir()],
        state_dir: Some(state.into()),
        ..Options::default()
    };
    engine::apply(&path, options)
}

pub fn no_manifest() -> String {
    format!("set `manifest` in {}", config::path().display())
}

/// To the second, which is all that anyone wants to see.
pub fn now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now)
}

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
    let note = state.join("agent.json");
    let mut due = Instant::now() + random_up_to(config.splay());
    let mut last_began = None;
    say!("started, version {}", process.version);
    // Being asked to stop is how an agent ends.
    while wait(&note, &mut process, &mut config, last_began, due)? {
        let began = Instant::now();
        last_began = Some(began);
        process.next_run_at = None;
        write(&note, &process, 0o644)?;
        match state::going(&state)? {
            // Waiting would only make for more runs than there should be.
            Some(busy) => say!("skipped a run: {busy}"),
            None => start_run(&program)?,
        }
        if command::interrupted() {
            break;
        }
        if identity(&program) != installed {
            say!("caravel was updated; starting the new version");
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
) -> Result<bool> {
    let left = |due: Instant| due.saturating_duration_since(Instant::now());
    loop {
        process.next_run_at = Some(now() + left(due));
        write(note, process, 0o644)?;
        let interval = config.interval();
        while config.interval() == interval {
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

/// So that not all servers ask for their code at the same moment.
fn random_up_to(most: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() % (most.as_millis() + 1);
    Duration::from_millis(random as u64)
}

/// Carry out a run in a process of its own, and pass on every request to stop.
fn start_run(program: &Path) -> Result<()> {
    let mut run = Command::new(program);
    run.args(arguments("once"));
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
