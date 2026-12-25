use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use caravel::command;
use caravel::engine::{self, Options};
use clap::{Parser, Subcommand};

/// Configuration management with Rust resources and Luau manifests.
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Apply a manifest to this system
    Apply {
        /// A .cvl manifest, or a Caravel code directory
        manifest: PathBuf,
        /// Report what would change without changing anything
        #[arg(long)]
        check: bool,
        /// Show text diffs of file content changes on screen
        #[arg(long)]
        diff: bool,
        /// Write a JSON report of the run to this path
        #[arg(long, value_name = "PATH")]
        report: Option<PathBuf>,
    },
    /// Print the AI assistant skill for writing manifests
    Skill,
    /// Print Luau type definitions for editors
    Types {
        /// Print the parameter descriptions for luau-lsp's --docs instead
        #[arg(long)]
        docs: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<bool> {
    let (manifest, check, diff, report) = match cli.command {
        Command::Types { docs } => {
            print!(
                "{}",
                if docs {
                    engine::TYPE_DOCS
                } else {
                    engine::TYPES
                }
            );
            return Ok(true);
        }
        Command::Skill => {
            print!("{}", engine::SKILL);
            return Ok(true);
        }
        Command::Apply {
            manifest,
            check,
            diff,
            report,
        } => (manifest, check, diff, report),
    };

    command::handle_signals()?;
    let result = engine::apply(
        &manifest,
        Options {
            check,
            diff,
            facts_dir: Some(engine::FACTS_DIR.into()),
            ..Options::default()
        },
    )?;
    result.print_summary();
    if let Some(path) = report {
        result
            .write(&path)
            .with_context(|| format!("writing report to {}", path.display()))?;
    }
    Ok(result.succeeded())
}
