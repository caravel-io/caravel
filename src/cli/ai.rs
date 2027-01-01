//! `caravel ai skill`: texts that teach an AI assistant to work with Caravel.

use anyhow::Result;
use clap::{Subcommand, ValueEnum};

use crate::engine;
use crate::output;

#[derive(Subcommand)]
pub enum Command {
    /// Print a skill, which teaches an AI assistant to work with Caravel. Without a name, say which there are and how to use one
    Skill {
        /// Which skill
        name: Option<Skill>,
    },
}

#[derive(ValueEnum, Clone, Copy)]
pub enum Skill {
    /// Write, check and debug manifests
    Manifest,
    /// Set up and run the agent on a host
    Agent,
    /// Write, test and publish modules
    Module,
    /// Set up and run caravel-server
    Server,
}

impl Skill {
    pub fn text(self) -> &'static str {
        match self {
            Self::Manifest => engine::SKILL,
            Self::Agent => engine::AGENT_SKILL,
            Self::Module => engine::MODULE_SKILL,
            Self::Server => engine::SERVER_SKILL,
        }
    }
}

/// Every assistant looks in another place, so this only shows how, and nothing installs them.
fn overview() -> String {
    let skills: String = Skill::value_variants()
        .iter()
        .filter_map(ValueEnum::to_possible_value)
        .map(|value| {
            let help = value.get_help().map(ToString::to_string);
            let help = help.unwrap_or_default().to_lowercase();
            let command = format!("caravel ai skill {}", value.get_name());
            format!("  {command:<27} {help}\n")
        })
        .collect();
    format!(
        "A skill is a text that teaches an AI assistant to work with Caravel. Print one with:

{skills}
Save it where your assistant looks for skills. For Claude Code, that is:

  mkdir -p ~/.claude/skills/caravel
  caravel ai skill manifest > ~/.claude/skills/caravel/SKILL.md

For any other assistant, save it as a file and tell the assistant to read it, or say:
\"Run `caravel ai skill manifest` and read all of it before you write code for Caravel.\"
"
    )
}

pub fn run(command: Command) -> Result<bool> {
    let Command::Skill { name } = command;
    match name {
        Some(skill) => output::data(skill.text().as_bytes())?,
        None => output::data(overview().as_bytes())?,
    }
    Ok(true)
}
