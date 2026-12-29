//! The `caravel` command tree. It lives in the library so that the command line
//! reference can be generated from it.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use nix::sys::stat::{Mode, umask};

use crate::command;
use crate::config as settings;
use crate::docs;
use crate::engine::{self, Options, Purpose};
use crate::module::Module;
use crate::output;
use crate::project::{Modules, find_base, modules_of};
use crate::report::Report;
use crate::reports as kept;
use crate::state::{self, Lock};
use crate::uplink;

pub mod agent;
pub mod config;
pub mod facts;
pub mod history;
pub mod init;
pub mod module;
pub mod reports;
mod scratch;
pub mod secrets;
pub mod validate;

/// Configuration management with Rust resources and Luau manifests.
#[derive(Parser)]
#[command(version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Print without colors. They are also off when the output is not a terminal, or when
    /// the variable NO_COLOR is set
    #[arg(long, global = true)]
    pub no_color: bool,
    /// Use this file for the settings of this machine, instead of /etc/caravel/config.toml
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start a project or a module, or add CI or a git hook to one
    #[command(long_about = init::HELP)]
    Init(init::Command),
    /// Check code for mistakes without looking at or changing the system
    #[command(long_about = validate::HELP)]
    Validate(validate::Command),
    /// Apply a manifest to this system
    #[command(group(ArgGroup::new("what").required(true).args(["path", "execute"])))]
    Apply {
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
    },
    #[command(about = facts::ABOUT, long_about = facts::HELP)]
    Facts(facts::Command),
    /// Use modules, and write your own
    #[command(subcommand)]
    Module(module::Command),
    /// Apply this machine's manifest on a schedule
    #[command(subcommand)]
    Agent(agent::Command),
    /// Change the settings of this machine
    #[command(subcommand, long_about = config::HELP)]
    Config(config::Command),
    /// Show the old versions of files that Caravel replaced or deleted, or put one back
    #[command(long_about = history::HELP)]
    History(history::Command),
    /// Show what earlier runs did on this machine
    #[command(long_about = reports::HELP)]
    Reports(reports::Command),
    /// Encrypted values and files
    #[command(subcommand)]
    Secrets(secrets::Command),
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
    /// Directory of custom facts, instead of the default. Repeat it to use several; later
    /// ones win
    #[arg(long = "facts-dir", value_name = "DIR")]
    facts_dirs: Vec<PathBuf>,
}

impl FactsDir {
    /// Those to use: the ones named, or this machine's.
    pub fn dirs(self) -> Result<Vec<PathBuf>> {
        if !self.facts_dirs.is_empty() {
            return Ok(self.facts_dirs);
        }
        Ok(vec![settings::read()?.facts_dir()])
    }
}

/// Shared by every command that decrypts.
#[derive(Args)]
pub struct KeyFile {
    /// Private key to use, instead of ~/.config/caravel/key.txt and /etc/caravel/key.txt
    #[arg(long, value_name = "FILE")]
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
    /// Print a skill, which teaches an AI assistant to write code for Caravel
    Skill {
        /// Which one
        #[arg(value_enum, default_value_t = Skill::Manifest)]
        name: Skill,
    },
}

#[derive(ValueEnum, Clone, Copy)]
pub enum Skill {
    /// How to write, check and debug manifests
    Manifest,
    /// How to write, test and release a module, in Luau or Rust
    Module,
}

/// The modules of the project this is run in. An editor needs the others when one is broken.
fn local_modules() -> Vec<Module> {
    let warn = |e| complain!("{} {e:#}", output::warning());
    let modules = || match find_base(&std::env::current_dir()?)? {
        Some(base) => modules_of(&base),
        None => Ok(Modules::without_project()),
    };
    let Ok(modules) = modules().map_err(warn) else {
        return vec![];
    };
    let open = |name| modules.open(name).map_err(warn).ok();
    modules.names().filter_map(open).collect()
}

pub fn run(cli: Cli) -> Result<bool> {
    if let Some(path) = cli.config {
        settings::choose(path);
    }
    // The mask of whoever starts Caravel could let everyone write to what a command of a manifest
    // makes, or hide it from the services that need it. The agent has this one too.
    if matches!(cli.command, Command::Apply { .. } | Command::Agent(_)) {
        umask(Mode::from_bits_truncate(0o022));
    }
    match cli.command {
        Command::Apply {
            path,
            execute,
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
        Command::Init(command) => init::run(command),
        Command::Validate(command) => validate::run(command),
        Command::Module(command) => module::run(command),
        Command::Secrets(command) => secrets::run(command),
        Command::Facts(command) => facts::run(command),
        Command::History(command) => history::run(command),
        Command::Reports(command) => reports::run(command),
        Command::Agent(command) => agent::run(command),
        Command::Config(command) => config::run(command),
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
        Command::Ai(Ai::Skill { name }) => {
            let skill = match name {
                Skill::Manifest => engine::SKILL,
                Skill::Module => engine::MODULE_SKILL,
            };
            output::data(skill.as_bytes())?;
            Ok(true)
        }
    }
}
