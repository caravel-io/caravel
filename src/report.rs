//! The record of one run. This JSON is what will later be uploaded to the inventory.

use std::borrow::Cow;
use std::path::Path;

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::output::{self, Colour, Stream};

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

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Changes were made.
    Apply,
    /// `--check`: nothing was changed.
    Check,
}

/// One difference between the system and the manifest.
#[derive(Serialize, JsonSchema, Debug, Clone)]
pub struct Change {
    /// The parameter that differed, such as `content` or `mode`, or what was done:
    /// `command`, `restart`, `reload` or `daemon-reload`.
    pub property: Cow<'static, str>,
    /// Which member, when one declaration covers several (a package list, or a
    /// folder of files).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Before. File content appears only as a SHA-256 hash, or `"(sensitive)"`.
    pub old: Value,
    /// After, or in check mode what it would be.
    pub new: Value,
}

impl Change {
    pub fn new(
        property: impl Into<Cow<'static, str>>,
        old: impl Into<Value>,
        new: impl Into<Value>,
    ) -> Self {
        Self {
            property: property.into(),
            item: None,
            old: old.into(),
            new: new.into(),
        }
    }

    pub fn of(mut self, item: &str) -> Self {
        self.item = Some(item.to_string());
        self
    }
}

#[derive(Serialize, JsonSchema, Debug)]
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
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

/// `caravel apply --report <file>` writes one JSON document per run, readable only by
/// its owner (mode `0600`). It is what an agent will later upload to the inventory.
///
/// - The run stops at the first failure, so later declarations are absent.
/// - A declaration rejected before running (bad parameters, a duplicate) is `failed`.
/// - Each `restart()` or `reload()`, direct or through `on_change`, has its own entry.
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
    /// Path of the manifest that was applied. Null if the agent has none, or could not get it.
    pub manifest: Option<String>,
    /// Hash of that manifest only, not of the files it requires.
    pub manifest_sha256: Option<String>,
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
        let s = &self.summary;
        let main = match self.mode {
            Mode::Apply => "changed",
            Mode::Check => "would change",
        };
        let counts: Vec<String> = [
            (s.unchanged, "unchanged", None),
            (s.changed, "changed", Some(Colour::Green)),
            (s.would_change, "would change", Some(Colour::Yellow)),
            (s.failed, "failed", Some(Colour::Red)),
            (s.skipped, "skipped", Some(Colour::Yellow)),
        ]
        .into_iter()
        // Whether anything changed is what a run is about, so say it even if nothing did.
        .filter(|(n, what, _)| *n > 0 || *what == main)
        .map(|(n, what, colour)| match colour {
            Some(colour) if n > 0 => output::paint(Stream::Out, colour, &format!("{n} {what}")),
            _ => format!("{n} {what}"),
        })
        .collect();
        let resources = match s.total {
            1 => "1 resource".to_string(),
            n => format!("{n} resources"),
        };
        let time = match self.duration_ms {
            ms if ms < 1000 => format!("{ms} ms"),
            ms if ms < 60_000 => format!("{:.1} s", ms as f64 / 1000.0),
            ms => format!("{} min {} s", ms / 60_000, ms / 1000 % 60),
        };
        let time = output::paint(Stream::Out, Colour::Dim, &format!("in {time}"));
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
