//! The `caravel` command tree. It lives in the library so that the command line
//! reference can be generated from it.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, Parser, Subcommand, ValueEnum};
use nix::sys::stat::{Mode, umask};

use crate::config as settings;
use crate::docs;
use crate::module::Module;
use crate::output;
use crate::project::{Modules, find_base, modules_of};

pub mod agent;
pub mod ai;
pub mod apply;
pub mod commands;
pub mod config;
pub mod facts;
pub mod fmt;
pub mod history;
pub mod init;
pub mod lint;
pub mod module;
mod picker;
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
    /// Find mistakes in code that are the same on every host
    #[command(long_about = lint::HELP)]
    Lint(lint::Command),
    /// Write code in one style
    #[command(long_about = fmt::HELP)]
    Fmt(fmt::Command),
    /// Check that code works on your hosts, by their facts
    #[command(long_about = validate::HELP)]
    Validate(validate::Command),
    /// Apply a manifest to this system
    Apply(apply::Command),
    #[command(about = facts::ABOUT, long_about = facts::HELP)]
    Facts(facts::Command),
    /// Use modules, and write your own
    #[command(subcommand)]
    Module(module::Command),
    /// Apply this machine's manifest on a schedule
    #[command(subcommand)]
    Agent(agent::Command),
    /// Run commands on the hosts of a caravel-server
    #[command(subcommand, long_about = commands::HELP)]
    Command(commands::Command),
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
    Ai(ai::Command),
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

/// Returns the exit status.
pub fn run(cli: Cli) -> Result<u8> {
    if let Some(path) = cli.config {
        settings::choose(path);
    }
    match cli.command {
        Command::Command(command) => commands::run(command),
        // Whatever failed has been printed.
        command => Ok(u8::from(!carry_out(command)?)),
    }
}

/// Returns whether it succeeded.
fn carry_out(command: Command) -> Result<bool> {
    // The mask of whoever starts Caravel could let everyone write to what a command of a manifest
    // makes, or hide it from the services that need it. The agent has this one too, and refuses
    // settings that everyone can write.
    if matches!(
        command,
        Command::Apply(_) | Command::Agent(_) | Command::Config { .. }
    ) {
        umask(Mode::from_bits_truncate(0o022));
    }
    match command {
        Command::Apply(command) => apply::run(command),
        Command::Init(command) => init::run(command),
        Command::Lint(command) => lint::run(command),
        Command::Fmt(command) => fmt::run(command),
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
        Command::Ai(command) => ai::run(command),
        Command::Command(command) => Ok(commands::run(command)? == 0),
    }
}
