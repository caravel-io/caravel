//! Write what belongs in `/usr/share` beside the program, which is pages for `man`, completions for shells and the files for Vim:
//! `cargo run --example genshare -- FOLDER`.

use std::fs;
use std::path::{Path, PathBuf};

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
    let to = PathBuf::from(to);
    for folder in ["ftdetect", "ftplugin", "indent", "syntax"] {
        let (file, into) = ("caravel.vim", to.join("vim/vimfiles").join(folder));
        fs::create_dir_all(&into)?;
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/vim");
        fs::copy(from.join(folder).join(file), into.join(file))?;
    }
    share::write(&to, &pages, Cli::command())
}
