//! The record of one run. A `caravel-server` gets this JSON too.

use std::path::Path;

use crate::resource::UNKNOWN;
use crate::secrets::MASK;
use anyhow::Result;
pub use caravel_devkit::Change;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::output::{self, Color, Stream};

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
    /// The resource, such as `File` or `apache.VirtualHost`, or `Callback` for a queued function that did not run.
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

/// An error with more about it that people see, but that is in no report, as it is not known what it
/// holds: the log of a service.
#[derive(Debug)]
pub struct Explained {
    pub error: String,
    pub details: String,
}

impl std::fmt::Display for Explained {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}

impl std::error::Error for Explained {}

/// A mistake whatever the properties of resources and the secrets are, such as the name of a parameter
/// that there is not. Others may only be there because these are not known without looking at the system.
#[derive(Debug)]
pub struct Certain(pub String);

impl Certain {
    /// `message` is about `name`, which the code may have made from such a property.
    pub fn about(name: &str, message: String) -> anyhow::Error {
        let made = name.contains(UNKNOWN) || name.contains(MASK);
        Self::or_not(!made, message)
    }

    /// An error with this message, which is certain if the one that it tells about was.
    pub fn or_not(certain: bool, message: String) -> anyhow::Error {
        match certain {
            true => Self(message).into(),
            false => anyhow::Error::msg(message),
        }
    }
}

impl std::fmt::Display for Certain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Certain {}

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

    /// Such as `2 changed` and `38 unchanged`, in this order and without those that are zero.
    pub fn counts(&self, of: &[Status]) -> Vec<String> {
        let some = of.iter().filter(|status| self.count(**status) > 0);
        some.map(|status| format!("{} {}", self.count(*status), status.word()))
            .collect()
    }
}

/// `caravel apply --report <file>` writes one JSON document per run, readable only by
/// its owner (mode `0600`). The agent writes the same to `/var/lib/caravel/report.json`. `caravel
/// reports` shows those of earlier runs. A
/// `caravel-server` gets it without the resources that did not change.
///
/// - The run stops at the first failure, so later declarations are absent.
/// - A declaration rejected before running (bad parameters, a duplicate) is `failed`.
/// - Each `restart()` or `reload()`, direct or through `on_change`, has its own entry.
/// - `--report` also writes one if the run could not begin, for example as there is no such manifest.
///   It then has no resources, and `error` says why.
/// - A manifest error, such as a syntax error, sets `error` with status `failed`.
/// - The agent also writes one if it has no manifest, or could not begin. It then has no
///   resources, and `error` says what went wrong, if anything did.
/// - A run stopped by Ctrl+C, SIGTERM or a lost connection still writes a report.
/// - Command strings and error output are recorded, so keep secrets out of them or set
///   `sensitive`.
#[derive(Serialize, JsonSchema, Debug)]
pub struct Report {
    /// Changes when a change to the report would break a consumer.
    pub schema_version: u32,
    /// A random UUID for this run.
    pub run_id: String,
    /// Version of `caravel` that ran.
    pub caravel_version: &'static str,
    /// The host's short name; empty if unknown.
    pub hostname: String,
    /// Name of the user who ran it. With `sudo`, that is whoever logged in, and not `root`. The runs of the agent have `root`.
    pub run_by: String,
    /// Path of the manifest that was applied, or `-e` for code from the command line. Null if the agent
    /// has none, or could not get it.
    pub manifest: Option<String>,
    /// Hash of that manifest or code only, not of the files it requires.
    pub manifest_sha256: Option<String>,
    /// The git commit that the agent took the code from, which stands for all of its files. Null if the code did not
    /// come from the `[source]` in the settings. It is always null for `caravel apply`, also in a git checkout, as the
    /// files there can have been edited since the commit.
    pub commit: Option<String>,
    /// Whether changes were allowed.
    pub mode: Mode,
    /// When the run began, RFC 3339.
    pub started_at: String,
    /// When it ended, RFC 3339.
    pub finished_at: String,
    /// How long it took.
    pub duration_ms: u64,
    /// The outcome of the whole run.
    pub status: Status,
    /// Why the run failed, if it did.
    pub error: Option<String>,
    /// More about it, which is only printed.
    #[serde(skip)]
    pub details: Option<String>,
    /// Counts by status.
    pub summary: Summary,
    /// Every declaration and service action, in order, unchanged ones included.
    pub resources: Vec<ResourceReport>,
    /// The facts the run saw, custom ones included. See the facts reference.
    #[schemars(with = "serde_json::Map<String, Value>")]
    pub facts: fact_rs::Facts,
    /// Facts that could not be gathered, each with `fact` and `message`.
    #[schemars(with = "Vec<std::collections::BTreeMap<String, String>>")]
    pub fact_warnings: Vec<fact_rs::Warning>,
}

impl Report {
    pub fn succeeded(&self) -> bool {
        self.status != Status::Failed
    }

    /// Fill in the totals and overall status from the recorded resources.
    pub fn finish(&mut self) {
        let mut s = Summary {
            total: self.resources.len(),
            ..Summary::default()
        };
        for r in &self.resources {
            match r.status {
                Status::Unchanged => s.unchanged += 1,
                Status::Changed => s.changed += 1,
                Status::WouldChange => s.would_change += 1,
                Status::Failed => s.failed += 1,
                Status::Skipped => s.skipped += 1,
            }
        }
        self.status = if self.error.is_some() || s.failed > 0 {
            Status::Failed
        } else if s.changed > 0 {
            Status::Changed
        } else if s.would_change > 0 {
            Status::WouldChange
        } else {
            Status::Unchanged
        };
        self.summary = s;
    }

    pub fn print_summary(&self) {
        if let Some(error) = &self.error {
            output::failure(error);
        }
        if let Some(details) = self.details.as_deref().filter(|d| !d.is_empty()) {
            output::note(details);
        }
        let s = &self.summary;
        let main = match self.mode {
            Mode::Apply => Status::Changed,
            Mode::Check => Status::WouldChange,
        };
        let counts: Vec<String> = [
            (Status::Unchanged, None),
            (Status::Changed, Some(Color::Green)),
            (Status::WouldChange, Some(Color::Blue)),
            (Status::Failed, Some(Color::Red)),
            (Status::Skipped, Some(Color::Bold)),
        ]
        .into_iter()
        // Whether anything changed is what a run is about, so say it even if nothing did.
        .filter(|(status, _)| s.count(*status) > 0 || *status == main)
        .map(|(status, color)| {
            let text = format!("{} {}", s.count(status), status.word());
            match color {
                Some(color) if s.count(status) > 0 => output::paint(Stream::Out, color, &text),
                _ => text,
            }
        })
        .collect();
        let resources = match s.total {
            1 => "1 resource".to_string(),
            n => format!("{n} resources"),
        };
        let time = output::duration(self.duration_ms);
        let time = output::paint(Stream::Out, Color::Dim, &format!("in {time}"));
        output::note(&format!("{resources}: {} {time}", counts.join(", ")));
    }

    /// The report as JSON.
    pub fn json(&self) -> Result<Vec<u8>> {
        let mut json = serde_json::to_vec_pretty(self)?;
        json.push(b'\n');
        Ok(json)
    }

    /// Write the report as JSON, readable only by its owner: it holds facts and commands.
    pub fn write(&self, path: &Path) -> Result<()> {
        output::write_file(path, &self.json()?, 0o600)
    }
}
