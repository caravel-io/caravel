//! The record of one run. This JSON is what will later be uploaded to the inventory.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

/// Bump when a change to the report would break a consumer.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Serialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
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
    /// `ensure`, `content`, `owner`, `group`, `mode`, `target`, `enable`,
    /// `daemon-reload`, `restart`, `reload` or `command`.
    pub property: &'static str,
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
    pub fn new(property: &'static str, old: impl Into<Value>, new: impl Into<Value>) -> Self {
        Self {
            property,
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
    /// `File`, `Exec`, `Package`, `Service`, or `Callback` for a queued function that did
    /// not run.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// The path or name. An `Exec` without a `name` uses its command.
    pub name: String,
    /// File that declared the resource, relative to the base directory.
    pub file: Option<String>,
    /// Line in `file`.
    pub line: Option<usize>,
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

#[derive(Serialize, JsonSchema, Debug, Default)]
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
/// - A run stopped by SIGINT or SIGTERM still writes a report.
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
    /// Path of the entrypoint manifest.
    pub manifest: String,
    /// Hash of the entrypoint only, not of the files it requires.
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
            complain!("error: {error}");
        }
        let s = &self.summary;
        let skipped = match s.skipped {
            0 => String::new(),
            n => format!(", {n} not run"),
        };
        say!(
            "{} resources: {} unchanged, {} changed, {} would change, {} failed{skipped} ({} ms)",
            s.total,
            s.unchanged,
            s.changed,
            s.would_change,
            s.failed,
            self.duration_ms
        );
    }

    /// Write the report as JSON, readable only by its owner: it holds facts and commands.
    pub fn write(&self, path: &Path) -> Result<()> {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.write_all(b"\n")?;
        file.persist(path)?;
        Ok(())
    }
}
