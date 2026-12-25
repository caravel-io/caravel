mod cli;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use caravel::command;
use caravel::engine::{self, Options};
use clap::{Args, Parser, Subcommand};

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
        path: PathBuf,
        /// Report what would change without changing anything
        #[arg(long)]
        check: bool,
        /// Show text diffs of file content changes on screen
        #[arg(long)]
        diff: bool,
        /// Write a JSON report of the run to this file
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        #[command(flatten)]
        facts: FactsDir,
    },
    /// Create and check Caravel code directories
    #[command(subcommand)]
    Project(cli::project::Command),
    #[command(about = cli::facts::ABOUT, long_about = cli::facts::HELP)]
    Facts(cli::facts::Command),
    /// Editor support
    #[command(subcommand)]
    Editor(Editor),
    /// Tools for AI assistants
    #[command(subcommand)]
    Ai(Ai),
}

/// Shared by every command that gathers facts.
#[derive(Args)]
pub struct FactsDir {
    /// Directory of custom facts
    #[arg(long, value_name = "DIR", env = "CARAVEL_FACTS_DIR", default_value = engine::FACTS_DIR)]
    pub facts_dir: PathBuf,
}

#[derive(Subcommand)]
enum Editor {
    /// Print Luau type definitions for editors
    Types {
        /// Print the parameter descriptions for luau-lsp's --docs instead
        #[arg(long)]
        docs: bool,
    },
}

#[derive(Subcommand)]
enum Ai {
    /// Print the skill that teaches an AI assistant to write manifests
    Skill,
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
    match cli.command {
        Command::Apply {
            path,
            check,
            diff,
            report,
            facts,
        } => {
            command::handle_signals()?;
            let options = Options {
                check,
                diff,
                facts_dir: Some(facts.facts_dir),
                ..Options::default()
            };
            let result = engine::apply(&path, options)?;
            result.print_summary();
            if let Some(file) = report {
                result
                    .write(&file)
                    .with_context(|| format!("writing report to {}", file.display()))?;
            }
            Ok(result.succeeded())
        }
        Command::Project(command) => cli::project::run(command),
        Command::Facts(command) => cli::facts::run(command),
        Command::Editor(Editor::Types { docs }) => {
            let text = if docs {
                engine::TYPE_DOCS
            } else {
                engine::TYPES
            };
            print!("{text}");
            Ok(true)
        }
        Command::Ai(Ai::Skill) => {
            print!("{}", engine::SKILL);
            Ok(true)
        }
    }
}
