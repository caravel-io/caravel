//! `caravel reports`: what earlier runs did.

use anyhow::{Context as _, Result, bail};
use clap::Args;
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::Format;
use crate::config;
use crate::engine;
use crate::output;
use crate::report::{Mode, ResourceReport, Status, Summary};
use crate::reports::{self, Kept};
use crate::state;
use crate::time::with_date;

pub const HELP: &str =
    "Show the runs that changed this machine or tried to, newest first, or what one of them did.

  sudo caravel reports                      all runs
  sudo caravel reports 3f1c2ab9             one run, with every change
  sudo caravel reports 3f1c2ab9 --output json

Each line has the time, the start of the ID of the run, how it ended, who ran it, and the manifest. The
runs of the agent are here, and those of `caravel apply`, but not with --check.

Reports stay on this machine, and only root can read them. `[reports]` in /etc/caravel/config.toml
sets for how long, and how many.";

/// How many characters of an ID to show, and the fewest to accept.
const SHOWN: usize = 8;
const FEWEST: usize = 4;

#[derive(Args)]
pub struct Command {
    /// The ID of a run, or the start of it
    #[arg(value_name = "RUN")]
    id: Option<String>,
    /// How to print. For one run, the JSON is its report
    #[arg(long, value_enum, default_value = "text")]
    output: Format,
}

/// What the list shows of a report.
#[derive(Serialize, Deserialize)]
struct Run {
    run_id: String,
    #[serde(with = "time::serde::rfc3339")]
    started_at: OffsetDateTime,
    duration_ms: u64,
    run_by: String,
    manifest: Option<String>,
    commit: Option<String>,
    mode: Mode,
    status: Status,
    error: Option<String>,
    summary: Summary,
}

pub fn run(command: Command) -> Result<bool> {
    let state = state::dir()?;
    let limits = config::read()?.reports();
    match command.id {
        None => list(&reports::list(&state, limits)?, command.output)?,
        Some(id) => {
            if id.len() < FEWEST || !id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                bail!(
                    "give at least the first {FEWEST} characters of an ID that `caravel reports` shows"
                );
            }
            let kept = reports::find(&state, limits, &id)?;
            let kept =
                kept.with_context(|| format!("no run with the ID {id} is kept{}", whose()))?;
            match command.output {
                Format::Text => show(&kept)?,
                Format::Json => output::data(&kept.read()?)?,
            }
        }
    }
    Ok(true)
}

/// Say whose reports these are, as those of root are what most look for.
fn whose() -> &'static str {
    match Uid::effective().is_root() {
        true => "",
        false => " of your own runs; use sudo for those of root",
    }
}

fn read<T: serde::de::DeserializeOwned>(kept: &Kept) -> Result<T> {
    let report = serde_json::from_slice(&kept.read()?);
    report.with_context(|| format!("the report of the run {} is damaged", kept.run_id))
}

fn list(all: &[Kept], format: Format) -> Result<()> {
    // One that is damaged must not hide the others.
    let runs = all.iter().filter_map(|kept| match read::<Run>(kept) {
        Ok(run) => Some(run),
        Err(e) => {
            complain!("{} {e:#}", output::warning());
            None
        }
    });
    if let Format::Json = format {
        let text = serde_json::to_string_pretty(&runs.collect::<Vec<_>>())?;
        return output::data(format!("{text}\n").as_bytes());
    }
    // One at a time, as there can be thousands and most people look at the first.
    for run in runs {
        say!("{}", line(&run));
    }
    if all.is_empty() {
        complain!("nothing is kept{}", whose());
    }
    Ok(())
}

fn line(run: &Run) -> String {
    let commit = run.commit.as_deref().map(|c| format!(" ({})", start(c)));
    format!(
        "{}  {}  {:12}  {}  {}{}",
        with_date(run.started_at),
        start(&run.run_id),
        status(run),
        run.run_by,
        manifest(run),
        commit.unwrap_or_default(),
    )
}

fn start(id: &str) -> &str {
    id.get(..SHOWN).unwrap_or(id)
}

/// As in the output of a run.
fn status(run: &Run) -> String {
    let text = match run.status {
        Status::Failed => return "failed".into(),
        Status::Changed | Status::WouldChange => {
            format!("{} {}", run.summary.count(run.status), run.status.word())
        }
        _ => "unchanged".into(),
    };
    match run.summary.failed {
        0 => text,
        _ => format!("{text}, {}", run.summary.said(Status::Failed, run.status)),
    }
}

fn manifest(run: &Run) -> &str {
    run.manifest.as_deref().unwrap_or("(no manifest)")
}

/// The report of one run, as far as people want to see it.
#[derive(Deserialize)]
struct Whole {
    #[serde(flatten)]
    run: Run,
    caravel_version: String,
    resources: Vec<ResourceReport>,
}

fn show(kept: &Kept) -> Result<()> {
    let whole: Whole = read(kept)?;
    let run = &whole.run;
    let mode = match run.mode {
        Mode::Apply => "",
        Mode::Check => ", only checked, as the agent was paused",
    };
    say!("run       {}", run.run_id);
    say!("started   {}{mode}", with_date(run.started_at));
    say!("took      {}", output::duration(run.duration_ms));
    say!("by        {}", run.run_by);
    say!("manifest  {}", manifest(run));
    if let Some(commit) = &run.commit {
        say!("commit    {commit}");
    }
    say!("caravel   {}", whole.caravel_version);
    let resources = whole.resources.iter();
    let mut lines = resources
        // Why the run failed is said below.
        .filter(|r| {
            r.status != Status::Unchanged && (r.status != Status::Failed || run.error.is_none())
        })
        .map(|r| match &r.error {
            Some(error) => format!("{}: {error}", engine::describe(r)),
            None => engine::describe(r),
        })
        .peekable();
    if lines.peek().is_some() {
        say!("");
    }
    for line in lines {
        say!("{line}");
    }
    say!("");
    if let Some(error) = &run.error {
        output::failure(error);
    }
    let counts = run.summary.counts(
        &[
            Status::Unchanged,
            Status::Changed,
            Status::WouldChange,
            Status::Failed,
            Status::Skipped,
        ],
        run.status,
    );
    say!(
        "{}",
        match counts.is_empty() {
            true => "no resources".into(),
            false => counts.join(", "),
        }
    );
    Ok(())
}
