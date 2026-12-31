//! What is remembered of the agent, for its status: whether it runs, its last run, and whether it is paused.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::address::without_password;
use crate::config::{self};
use crate::module::git::Pin;
use crate::report::{Mode, Status, Summary};
use crate::state::{self, read, write};
use crate::time::readable;
use crate::uplink;

/// What the process that keeps time is up to.
#[derive(Serialize, Deserialize, Default)]
pub struct Process {
    pub(super) pid: i32,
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
    // The last one is there as soon as the host has joined a server, before the agent ever ran.
    let files = ["agent.json", "last-run.json", "pause.json", uplink::LINK];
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
