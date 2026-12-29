//! What both the commands and the web GUI say about hosts and runs.

use anyhow::Result;
use caravel_protocol::output;
use caravel_protocol::report::{Mode, Status};
use caravel_protocol::time::{readable, short};
use serde::Serialize;
use time::OffsetDateTime;

use crate::db::Run;

/// Print JSON, with everything that a terminal could act on written as an escape.
pub fn json(value: &impl Serialize) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        // Those below a space are escaped already, and all of these can only be in strings.
        match c {
            '\n' | ' '..='~' => safe.push(c),
            c => {
                let mut units = [0; 2];
                safe.extend(
                    c.encode_utf16(&mut units)
                        .iter()
                        .map(|unit| format!("\\u{unit:04x}")),
                );
            }
        }
    }
    output::data(format!("{safe}\n").as_bytes())
}

/// A size for people.
pub fn bytes(size: u64) -> String {
    match size {
        0..1000 => format!("{size} bytes"),
        1000..1_000_000 => format!("{:.1} kB", size as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", size as f64 / 1e6),
        _ => format!("{:.1} GB", size as f64 / 1e9),
    }
}

pub fn ago(time: OffsetDateTime) -> String {
    let ago = OffsetDateTime::now_utc() - time;
    format!("{} ago", short(ago.try_into().unwrap_or_default()))
}

/// Such as `11:42, 2 changed, 38 unchanged`.
pub fn describe(run: &Run) -> String {
    let s = &run.summary;
    let mut parts = vec![readable(run.finished_at)];
    if run.mode == Mode::Check {
        parts.push("only checked".into());
    }
    if run.status == Status::Failed {
        parts.push("failed".into());
    }
    parts.extend(s.counts(&[
        Status::Changed,
        Status::WouldChange,
        Status::Unchanged,
        Status::Skipped,
    ]));
    if s.total == 0 && run.status != Status::Failed {
        parts.push("nothing to apply".into());
    }
    parts.join(", ")
}
