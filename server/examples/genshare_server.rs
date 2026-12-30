//! Like `genshare`, for the server: `cargo run -p caravel-server --example genshare_server -- FOLDER`.

use std::path::PathBuf;

use anyhow::Context as _;
use caravel::docs;
use caravel_server::cli::Cli;
use clap::CommandFactory as _;

#[path = "../../examples/share/mod.rs"]
mod share;

fn main() -> anyhow::Result<()> {
    let to = std::env::args_os().nth(1).context("name a folder")?;
    let pages = docs::man_of_commands(Cli::command(), 8);
    share::write(&PathBuf::from(to), &pages, Cli::command())
}
