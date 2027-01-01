//! `caravel apply`.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{ArgGroup, Args};

use super::{FactsDir, Format, KeyFile};
use crate::engine::{self, Options, Purpose};
use crate::output;
use crate::report::Report;
use crate::reports as kept;
use crate::state::{self, Lock};
use crate::uplink;

pub const HELP: &str = "Apply a manifest to this system.

The code runs from top to bottom. Each resource is compared with the system when its turn comes, and
only what differs is changed. What is in `on_change` runs at the end.

Mistakes that can be found without looking at the system stop the run before the first change. After
that, it stops at the first failure: what was changed before stays as it is, and the rest is not
applied. `caravel.try` and [events] in Caravel.toml can handle a failure.

Only one run can change a system at a time, so this one waits if another is going. With --check,
it prints what would change, and does not wait.";

#[derive(Args)]
#[command(group(ArgGroup::new("what").required(true).args(["path", "execute"])))]
pub struct Command {
    /// A manifest, or a folder with an init.cvl
    path: Option<PathBuf>,
    /// Run this code instead of a manifest, with the modules and paths of the project in the current
    /// folder, if there is one. The history of the shell and the list of processes show it, so do
    /// not put secrets in it
    #[arg(long, short, value_name = "CODE")]
    execute: Option<String>,
    /// Report what would change without changing anything. The code itself still runs, and so do
    /// guard commands: do not use it on code that you do not trust
    #[arg(long)]
    check: bool,
    /// Show text diffs of file content changes on screen, but not of files that only some users
    /// can read
    #[arg(long)]
    diff: bool,
    /// Also list what is already as declared, and where everything is declared
    #[arg(long, short)]
    verbose: bool,
    /// How to print the run. The JSON is the run report, with every resource
    #[arg(long, value_enum, default_value = "text")]
    output: Format,
    /// Write a JSON report of the run to this file
    #[arg(long, value_name = "FILE")]
    report: Option<PathBuf>,
    #[command(flatten)]
    facts: FactsDir,
    #[command(flatten)]
    key: KeyFile,
}

/// Returns whether it succeeded.
pub fn run(command: Command) -> Result<bool> {
    let Command {
        path,
        execute,
        check,
        diff,
        verbose,
        output,
        report,
        facts,
        key,
    } = command;
    crate::command::handle_signals()?;
    if let Format::Json = output {
        output::data_only();
    }
    let apply = || -> Result<Report> {
        let state = state::dir()?;
        // Checking changes nothing, so it need not wait for another run.
        let _lock = match check {
            true => None,
            false => {
                let what = path.as_ref().map(|path| path.display().to_string());
                let what = what.unwrap_or_else(|| "code from the command line".into());
                let doing = format!("{what} is being applied");
                Some(Lock::take(&state, &doing)?)
            }
        };
        let options = Options {
            purpose: Purpose::of(check),
            diff,
            verbose,
            facts_dirs: facts.dirs()?,
            key_file: key.key_file,
            state_dir: Some(state.clone()),
            ..Options::default()
        };
        let result = match (&path, &execute) {
            (Some(path), _) => engine::apply(path, options)?,
            (None, Some(code)) => engine::apply_code(code, options)?,
            (None, None) => bail!("name a manifest, or give code with -e"),
        };
        result.print_summary();
        if !check {
            kept::keep(&state, &result);
        }
        uplink::keep(&state, &result);
        state::label(&state);
        Ok(result)
    };
    let json = matches!(output, Format::Json);
    let (result, error) = match apply() {
        Ok(result) => (result, None),
        // Whatever reads the report should learn of this too.
        Err(e) if json || report.is_some() => {
            // The facts of this host may be what is wrong.
            let Ok(mut failed) = engine::gather(&[], None)
                .and_then(|facts| engine::failed_report(&facts, check, &e))
            else {
                return Err(e);
            };
            let manifest = path.as_ref().map(|path| path.display().to_string());
            failed.manifest = Some(manifest.unwrap_or_else(|| "-e".into()));
            (failed, Some(e))
        }
        Err(e) => return Err(e),
    };
    if json {
        output::data(&result.json()?)?;
    }
    if let Some(file) = report {
        result
            .write(&file)
            .with_context(|| format!("writing report to {}", file.display()))?;
    }
    match error {
        Some(e) => Err(e),
        None => Ok(result.succeeded()),
    }
}
