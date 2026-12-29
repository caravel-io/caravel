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
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::address::without_password;
use crate::command;
use crate::config::{self, Config};
use crate::engine::{self, Options, Purpose};
use crate::module::git::{Locked, Missing, Pin, Refused};
use crate::output;
use crate::project::{Project, inside};
use crate::report::{Mode, Report, Status, Summary};
use crate::reports;
use crate::resource::common::shell_quote;
use crate::state::{self, Lock, read, write};
use crate::time::{now, readable};
use crate::upgrade;
use crate::uplink;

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
    /// Whether it used the last code it had, as git could not be reached.
    pub offline: bool,
    /// Why git refused to give the code, or that it has no such repository. The run then used the last code too, but
    /// counts as failed.
    pub refused: Option<String>,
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
        let pause: Option<Self> = read(&state::file(state, "pause.json"))?;
        Ok(pause.filter(|p| {
            p.until
                .is_none_or(|until| until > OffsetDateTime::now_utc())
        }))
    }

    pub fn write(&self, state: &Path) -> Result<()> {
        write(&state::file(state, "pause.json"), self, 0o644)
            .context("to pause the agent, use sudo")
    }

    /// Whether there was one.
    pub fn end(state: &Path) -> Result<bool> {
        let was = Self::read(state)?.is_some();
        match fs::remove_file(state::file(state, "pause.json")) {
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

/// The folder with the agent's files. The agent is root's, also when someone else asks about it.
pub fn folder() -> Result<PathBuf> {
    let system = Path::new(state::SYSTEM);
    let files = ["agent.json", "last-run.json", "pause.json"];
    match config::read() {
        Ok(config)
            if config.state_dir.is_some()
                || !files.iter().any(|f| state::file(system, f).exists()) =>
        {
            state::dir()
        }
        Ok(_) => Ok(system.into()),
        // The status is of most use when the settings hold a mistake.
        Err(_) => Ok(config::state_dir_despite_mistakes().unwrap_or_else(|| system.into())),
    }
}

/// The agent that is running, if there is one.
pub fn process(state: &Path) -> Result<Option<Process>> {
    let process: Option<Process> = read(&state::file(state, "agent.json"))?;
    Ok(process.filter(Process::is_alive))
}

pub fn last_run(state: &Path) -> Result<Option<LastRun>> {
    read(&state::file(state, "last-run.json"))
}

/// The code to run: a folder, with the commit it is from if it comes from git.
struct Code {
    folder: PathBuf,
    locked: Locked,
    offline: bool,
    refused: Option<String>,
}

/// Delete a folder with code, or what is left of one. It loses its name first, as a folder named
/// after a commit is taken to hold all of it.
fn remove_code(path: &Path) -> std::io::Result<()> {
    let old = path.with_file_name(format!(".old-{}", uuid::Uuid::new_v4()));
    fs::rename(path, &old)?;
    fs::remove_dir_all(&old)
}

/// Get the code from git, or what was downloaded last if git cannot be reached or refuses.
///
/// That of another branch than in the settings is only for one run. So it does not replace the last
/// code, and the next run with the settings removes it.
fn download(state: &Path, pin: &Pin, in_settings: bool) -> Result<Code> {
    let (all, note) = (state.join("project"), state::file(state, "project.json"));
    let newest = pin.clone().resolve().and_then(|locked| {
        let folder = locked.folder_in(&all)?;
        Ok((folder, locked))
    });
    match newest {
        Ok((folder, locked)) if !in_settings => Ok(Code {
            folder,
            locked,
            offline: false,
            refused: None,
        }),
        Ok((folder, locked)) => {
            // The address may hold a password.
            write(&note, &locked, 0o600)?;
            // Only the last one is of use.
            let entries: Vec<_> = fs::read_dir(&all)?.collect::<Result<_, _>>()?;
            for path in entries.iter().map(fs::DirEntry::path) {
                if path != folder {
                    remove_code(&path).with_context(|| format!("removing {}", path.display()))?;
                }
            }
            Ok(Code {
                folder,
                locked,
                offline: false,
                refused: None,
            })
        }
        // To go on with the code of a branch that was deleted would hide that it is gone.
        Err(e) if e.is::<Missing>() => Err(e),
        Err(e) => {
            let last: Option<Locked> = read(&note)?;
            let last = last.filter(|last| last.pin == *pin && !command::interrupted());
            let Some(locked) = last.filter(|last| all.join(&last.commit).is_dir()) else {
                return Err(e);
            };
            complain!("{} {e:#}", output::warning());
            complain!("using the last code that was downloaded: {locked}");
            // Everyone may read this one.
            let refused =
                (e.downcast_ref::<Refused>()).map(|e| without_password(&e.line, &pin.git));
            Ok(Code {
                folder: locked.folder_in(&all)?,
                locked,
                offline: refused.is_none(),
                refused,
            })
        }
    }
}

/// What someone who starts a run by hand can choose.
#[derive(Default)]
pub struct Choice {
    /// Only look, which is not a run to remember.
    pub check: bool,
    pub diff: bool,
    /// Instead of the one in the settings.
    pub branch: Option<String>,
}

/// One run with the settings of this machine. Returns whether it went well.
///
/// There is always a report, also if there was nothing to apply or the run could not begin. Only
/// what someone tries by hand leaves none if it changes nothing: a check, or a branch that cannot be
/// used.
pub fn once(choice: &Choice) -> Result<bool> {
    let state = state::dir().or_else(|_| state::dir_despite_mistakes())?;
    // A check takes it too, or another run could remove the code that it reads.
    let doing = match choice.check {
        true => "someone is checking what the agent would do",
        false => "the agent is applying its manifest",
    };
    let _lock = Lock::take(&state, doing)?;
    // Read after waiting for other runs, so that these are as they are now.
    let config = match config::read() {
        Err(e) if !choice.check => {
            record_mistake(&state, &e)?;
            return Err(e);
        }
        config => config?,
    };
    if choice.branch.is_some() && config.source.is_none() {
        bail!(
            "--branch needs a [source] with the git repository, in {}",
            config::path().display()
        );
    }
    let pause = Pause::read(&state)?.filter(|_| !choice.check);
    let check = choice.check || pause.is_some();
    let mut last = LastRun {
        finished_at: now(),
        manifest: config.manifest.clone(),
        source: None,
        commit: None,
        offline: false,
        refused: None,
        mode: if check { Mode::Check } else { Mode::Apply },
        status: Status::Failed,
        error: None,
        summary: Summary::default(),
    };
    if let Some(pause) = &pause {
        say!("{pause}");
    }
    let (mut report, error) = match &config.manifest {
        Some(manifest) => match attempt(&state, &config, manifest, check, choice, &mut last) {
            Ok(mut report) => {
                add_refusal(&mut report, &mut last);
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
                let facts = engine::gather(&[config.facts_dir()], None)?;
                let mut report = engine::failed_report(&facts, check, &e)?;
                add_refusal(&mut report, &mut last);
                (report, Some(e))
            }
        },
        None => {
            say!("nothing to apply; {}", no_manifest());
            let facts = engine::gather(&[config.facts_dir()], None)?;
            (engine::empty_report(&facts, check)?, None)
        }
    };
    if choice.check || choice.branch.is_some() && error.is_some() {
        return error.map_or(Ok(report.succeeded()), Err);
    }
    report.commit = last.commit.clone();
    record(&state, &report, last)?;
    match error {
        Some(e) => Err(e),
        None => Ok(report.succeeded()),
    }
}

/// A run with old code, as git refused to give the newest, has failed, whatever that code did. Otherwise nobody
/// notices that new code does not arrive any more.
fn add_refusal(report: &mut Report, last: &mut LastRun) {
    let Some(refused) = &mut last.refused else {
        return;
    };
    // First, as it is one line, and an error of the manifest can be long.
    let error = report.error.take();
    let all = [Some(refused.as_str()), error.as_deref()];
    report.error = Some(all.into_iter().flatten().collect::<Vec<_>>().join("\n"));
    if error.is_some() && last.error.is_none() {
        // Not that error itself, as everyone can read this one.
        *refused += "; the manifest failed too, and `sudo caravel reports` says why";
    }
    report.finish();
}

/// Leave the report of a run where people, the server and `caravel agent status` find it.
fn record(state: &Path, report: &Report, last: LastRun) -> Result<()> {
    report.write(&state.join("report.json"))?;
    reports::keep(state, report);
    uplink::keep(state, report);
    let last = LastRun {
        finished_at: now(),
        status: report.status,
        summary: report.summary.clone(),
        ..last
    };
    write(&state::file(state, "last-run.json"), &last, 0o644)
}

/// Record a run that could not begin because the settings hold a mistake.
fn record_mistake(state: &Path, error: &anyhow::Error) -> Result<()> {
    let text = format!("{error:#}");
    // The first line says where it is, and the last one what it is. Between them is the line of the file.
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    let line = lines.next_back().map(|last| format!("{first}: {last}"));
    // Not with the folder in the settings, as that is not known.
    let report = engine::failed_report(&engine::gather(&[], None)?, false, error)?;
    let last = LastRun {
        finished_at: now(),
        manifest: None,
        source: None,
        commit: None,
        offline: false,
        refused: None,
        mode: Mode::Apply,
        status: Status::Failed,
        error: Some(line.unwrap_or_else(|| first.into())),
        summary: Summary::default(),
    };
    record(state, &report, last)
}

/// Refuse a manifest that every user can change, as the agent does what it says, often as root.
fn refuse_open(manifest: &Path) -> Result<()> {
    let real = manifest.canonicalize()?;
    for part in real.ancestors() {
        let mode = part.metadata()?.mode();
        // In a sticky folder such as /tmp, only the owner of a file can replace it.
        let sticky = part != real && mode & 0o1000 != 0;
        if mode & 0o002 != 0 && !sticky {
            bail!(
                "every user can change {}, and so what the agent does; take that right away with \
                 `chmod o-w {}`",
                part.display(),
                shell_quote(&part.display().to_string())
            );
        }
    }
    Ok(())
}

/// Get the code and apply it. `last` is told where it came from.
fn attempt(
    state: &Path,
    config: &Config,
    manifest: &Path,
    check: bool,
    choice: &Choice,
    last: &mut LastRun,
) -> Result<Report> {
    let options = Options {
        purpose: Purpose::of(check),
        diff: choice.diff,
        facts_dirs: vec![config.facts_dir()],
        state_dir: Some(state.into()),
        ..Options::default()
    };
    let path = match &config.source {
        Some(source) => {
            let usual = source.pin()?;
            let pin = match &choice.branch {
                Some(branch) => source.pin_of(branch)?,
                None => usual.clone(),
            };
            last.source = Some(Source::of(&pin));
            let code = download(state, &pin, pin == usual)?;
            if pin != usual {
                let (this, usual) = (&code.locked, &usual.version);
                say!("using branch {this} for this run only; the settings stay on {usual}");
            }
            last.commit = Some(code.locked.commit);
            last.offline = code.offline;
            last.refused = code.refused;
            let base = code.folder.canonicalize()?;
            let found = inside(&base, manifest);
            match found.with_context(|| format!("manifest {}", manifest.display())) {
                Ok(path) => path,
                // Only a project in the code itself can say what to do then.
                Err(e) if base.join(manifest).exists() || leads_up(manifest) => return Err(e),
                Err(e) => return not_there(&base.join(manifest), e, options, last),
            }
        }
        None if !manifest.exists() => {
            let error = anyhow!("there is no {}", manifest.display());
            return not_there(manifest, error, options, last);
        }
        None => {
            refuse_open(manifest)?;
            // They run as the same user.
            if let Ok(project) = Project::open(manifest) {
                project
                    .events
                    .all()
                    .try_for_each(|file| refuse_open(file))?;
            }
            manifest.into()
        }
    };
    engine::apply(&path, options)
}

fn leads_up(path: &Path) -> bool {
    path.is_absolute() || path.components().any(|c| c == Component::ParentDir)
}

/// There is no manifest at `path`. The status says so, also if the project has events to run.
fn not_there(
    path: &Path,
    error: anyhow::Error,
    options: Options,
    last: &mut LastRun,
) -> Result<Report> {
    let text = format!("{error:#}");
    let report = engine::not_there(path, error, options)?;
    last.error = text.lines().next().map(str::to_string);
    Ok(report)
}

pub fn no_manifest() -> String {
    format!("set `manifest` in {}", config::path().display())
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
    let note = state::file(&state, "agent.json");
    let mut due = Instant::now() + random_up_to(config.splay());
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

/// So that not all servers ask for their code at the same moment.
fn random_up_to(most: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() % (most.as_millis() + 1);
    Duration::from_millis(random as u64)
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
