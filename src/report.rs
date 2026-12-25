//! The record of one run. This JSON is what will later be uploaded to the inventory.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

/// Bump when a change to the report would break a consumer.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Unchanged,
    Changed,
    /// Check mode only: the resource differs from the manifest.
    WouldChange,
    Failed,
    /// Queued by `on_change` but not run because the run failed.
    Skipped,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Apply,
    Check,
}

/// One difference between the system and the manifest.
#[derive(Serialize, Debug, Clone)]
pub struct Change {
    pub property: &'static str,
    /// Which member, when one declaration covers several (a package list).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    pub old: Value,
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

#[derive(Serialize, Debug)]
pub struct ResourceReport {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub name: String,
    /// File that declared the resource, relative to the base directory.
    pub file: Option<String>,
    /// Line in `file`.
    pub line: Option<usize>,
    pub status: Status,
    pub changes: Vec<Change>,
    pub error: Option<String>,
    pub started_at: String,
    pub duration_ms: u64,
}

#[derive(Serialize, Debug, Default)]
pub struct Summary {
    pub total: usize,
    pub unchanged: usize,
    pub changed: usize,
    pub would_change: usize,
    pub failed: usize,
    pub skipped: usize,
}

#[derive(Serialize, Debug)]
pub struct Report {
    pub schema_version: u32,
    pub run_id: String,
    pub caravel_version: &'static str,
    pub hostname: String,
    pub manifest: String,
    pub manifest_sha256: Option<String>,
    pub mode: Mode,
    pub started_at: String,
    pub finished_at: String,
    pub duration_ms: u64,
    pub status: Status,
    /// Why the run failed, if it did.
    pub error: Option<String>,
    pub summary: Summary,
    pub resources: Vec<ResourceReport>,
    pub facts: fact_rs::Facts,
    /// Facts that could not be gathered, and why.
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
            eprintln!("error: {error}");
        }
        let s = &self.summary;
        let skipped = match s.skipped {
            0 => String::new(),
            n => format!(", {n} not run"),
        };
        println!(
            "{} resources: {} unchanged, {} changed, {} would change, {} failed{skipped} ({} ms)",
            s.total, s.unchanged, s.changed, s.would_change, s.failed, self.duration_ms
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
