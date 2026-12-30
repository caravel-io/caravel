//! The parts of a run report that a server reads too.

use std::fs;

use caravel_devkit::{Change, file::user_name};
use nix::unistd::geteuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Bump when a change to the report would break a consumer.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Already as declared.
    Unchanged,
    /// Changed to match.
    Changed,
    /// Check mode only: the resource differs from the manifest.
    WouldChange,
    /// Could not be checked or applied.
    Failed,
    /// Queued by `on_change` but not run because the run failed.
    Skipped,
}

impl Status {
    /// How it is said to people, everywhere.
    pub fn word(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Changed => "changed",
            Self::WouldChange => "would change",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Changes were made.
    Apply,
    /// `--check`: nothing was changed.
    Check,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
pub struct ResourceReport {
    /// The resource, such as `File` or `apache.VirtualHost`, `Callback` for a queued
    /// function that did not run, or `Code` for an error in the code of a `caravel.try`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The path or name. An `Exec` without a `name` uses its command.
    pub name: String,
    /// File that declared the resource, relative to the base directory.
    pub file: Option<String>,
    /// Line in `file`.
    pub line: Option<usize>,
    /// The resources of modules that declared it, such as `apache.VirtualHost example.com`,
    /// outermost first. Left out if the manifest did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub within: Vec<String>,
    /// What happened.
    pub status: Status,
    /// Each difference found.
    pub changes: Vec<Change>,
    /// Why it failed. For a command, up to 2000 bytes each of stderr and stdout, unless
    /// `sensitive` is set.
    pub error: Option<String>,
    /// When it began, RFC 3339.
    pub started_at: String,
    /// How long it took.
    pub duration_ms: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone)]
pub struct Summary {
    /// Entries in `resources`.
    pub total: usize,
    /// Count with status `unchanged`.
    pub unchanged: usize,
    /// Count with status `changed`.
    pub changed: usize,
    /// Count with status `would_change`.
    pub would_change: usize,
    /// Count with status `failed`.
    pub failed: usize,
    /// Count with status `skipped`.
    pub skipped: usize,
}

impl Summary {
    pub fn count(&self, status: Status) -> usize {
        match status {
            Status::Unchanged => self.unchanged,
            Status::Changed => self.changed,
            Status::WouldChange => self.would_change,
            Status::Failed => self.failed,
            Status::Skipped => self.skipped,
        }
    }

    /// Such as `2 changed`. `run` is the status of the whole run: if that has not failed, what did was handled.
    pub fn said(&self, status: Status, run: Status) -> String {
        let handled = match status == Status::Failed && run != Status::Failed {
            true => " (handled)",
            false => "",
        };
        format!("{} {}{handled}", self.count(status), status.word())
    }

    /// Such as `2 changed` and `38 unchanged`, in this order and without those that are zero.
    pub fn counts(&self, of: &[Status], run: Status) -> Vec<String> {
        let some = of.iter().filter(|status| self.count(**status) > 0);
        some.map(|status| self.said(*status, run)).collect()
    }
}

/// Who logged in to run this. The kernel keeps that through `sudo` and `su`, where logins are set up for it.
pub fn run_by() -> String {
    let login = fs::read_to_string("/proc/self/loginuid").ok();
    let login = login.and_then(|id| id.trim().parse::<u32>().ok());
    // The highest number is that nobody logged in, as for a service.
    let login = login.filter(|id| *id != u32::MAX);
    let me = geteuid().as_raw();
    // Only `sudo` can have set this for root, or root.
    let sudo = std::env::var("SUDO_USER").ok().filter(|_| me == 0);
    match (login, sudo) {
        (Some(id), _) => user_name(id),
        (None, Some(name)) => name,
        (None, None) => user_name(me),
    }
}
