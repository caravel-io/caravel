//! Write what belongs in `/usr/share` beside the program, which is pages for `man` and completions for shells:
//! `cargo run --example genshare -- FOLDER`.

use std::path::PathBuf;

use anyhow::Context as _;
use caravel::cli::Cli;
use caravel::docs;
use clap::CommandFactory as _;

#[path = "share/mod.rs"]
mod share;

fn main() -> anyhow::Result<()> {
    let to = std::env::args_os().nth(1).context("name a folder")?;
    let mut pages = docs::man_of_commands(Cli::command(), 1);
    pages.extend(docs::man_of_resources()?);
    share::write(&PathBuf::from(to), &pages, Cli::command())
}
