//! The `caravel` command tree. It lives in the library so that the command line
//! reference can be generated from it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::command;
use crate::docs;
use crate::engine::{self, Options};
use crate::module::Module;
use crate::output;
use crate::project::{find_base, modules_of};

pub mod facts;
pub mod module;
pub mod project;
mod scratch;
pub mod secrets;

/// Configuration management with Rust resources and Luau manifests.
#[derive(Parser)]
#[command(version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Print without colours. They are also off when the output is not a terminal, or when
    /// the variable NO_COLOR is set
    #[arg(long, global = true)]
    pub no_color: bool,
}

#[derive(Subcommand)]
pub enum Command {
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
        /// Also list what is already as declared, and where everything is declared
        #[arg(long, short)]
        verbose: bool,
        /// How to print the run. The JSON is the run report, with every resource
        #[arg(long, value_enum, env = "CARAVEL_OUTPUT", default_value = "text")]
        output: Format,
        /// Write a JSON report of the run to this file
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        #[command(flatten)]
        facts: FactsDir,
        #[command(flatten)]
        key: KeyFile,
    },
    /// Encrypted values and files
    #[command(subcommand)]
    Secrets(secrets::Command),
    /// Create and check Caravel code directories
    #[command(subcommand)]
    Project(project::Command),
    /// Write modules of your own
    #[command(subcommand)]
    Module(module::Command),
    #[command(about = facts::ABOUT, long_about = facts::HELP)]
    Facts(facts::Command),
    /// Editor support
    #[command(subcommand)]
    Editor(Editor),
    /// Tools for AI assistants
    #[command(subcommand)]
    Ai(Ai),
}

/// How a command prints its result.
#[derive(Clone, Copy, ValueEnum)]
pub enum Format {
    Text,
    Json,
}

/// Shared by every command that gathers facts.
#[derive(Args)]
pub struct FactsDir {
    /// Directory of custom facts, instead of the default. Repeat it, or separate several
    /// with `:`; later ones win
    #[arg(
        long = "facts-dir",
        value_name = "DIR",
        env = "CARAVEL_FACTS_DIR",
        value_delimiter = ':',
        default_value = engine::FACTS_DIR
    )]
    pub facts_dirs: Vec<PathBuf>,
}

/// Shared by every command that decrypts.
#[derive(Args)]
pub struct KeyFile {
    /// Private key to use, instead of ~/.config/caravel/key.txt and /etc/caravel/key.txt
    #[arg(long, value_name = "FILE", env = "CARAVEL_KEY_FILE")]
    pub key_file: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum Editor {
    /// Print Luau type definitions for editors, with the modules of the project it is run in
    Types {
        /// Print the parameter descriptions for luau-lsp's --docs instead
        #[arg(long)]
        docs: bool,
    },
}

#[derive(Subcommand)]
pub enum Ai {
    /// Print the skill that teaches an AI assistant to write manifests
    Skill,
}

/// The modules of the project this is run in. An editor needs the others when one is broken.
fn local_modules() -> Vec<Module> {
    let listed = std::env::current_dir().map_err(Into::into).and_then(|dir| {
        find_base(&dir)
            .map(modules_of)
            .unwrap_or(Ok(BTreeMap::new()))
    });
    let listed = listed.unwrap_or_else(|e| {
        complain!("{} {e:#}", output::warning());
        BTreeMap::new()
    });
    let modules = listed.iter().filter_map(|(name, dir)| {
        Module::open(name, dir)
            .map_err(|e| complain!("{} module {name}: {e:#}", output::warning()))
            .ok()
    });
    modules.collect()
}

pub fn run(cli: Cli) -> Result<bool> {
    match cli.command {
        Command::Apply {
            path,
            check,
            diff,
            verbose,
            output,
            report,
            facts,
            key,
        } => {
            command::handle_signals()?;
            if let Format::Json = output {
                output::data_only();
            }
            let options = Options {
                check,
                diff,
                verbose,
                facts_dirs: facts.facts_dirs,
                key_file: key.key_file,
                ..Options::default()
            };
            let result = engine::apply(&path, options)?;
            result.print_summary();
            if let Format::Json = output {
                output::data(&result.json()?)?;
            }
            if let Some(file) = report {
                result
                    .write(&file)
                    .with_context(|| format!("writing report to {}", file.display()))?;
            }
            Ok(result.succeeded())
        }
        Command::Project(command) => project::run(command),
        Command::Module(command) => module::run(command),
        Command::Secrets(command) => secrets::run(command),
        Command::Facts(command) => facts::run(command),
        Command::Editor(Editor::Types { docs }) => {
            let modules = local_modules();
            let text = if docs {
                docs::luau_documentation(&modules)
            } else {
                docs::luau_definitions(&modules)
            };
            output::data(text.as_bytes())?;
            Ok(true)
        }
        Command::Ai(Ai::Skill) => {
            output::data(engine::SKILL.as_bytes())?;
            Ok(true)
        }
    }
}
