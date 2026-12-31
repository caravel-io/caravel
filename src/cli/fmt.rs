//! `caravel fmt`: write code in one style.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Args;

use super::lint::{Target, syntax};
use crate::format::format;
use crate::output::{self, Color, Stream};
use crate::project::{EXTENSION, files_below};

pub const HELP: &str = "Write the code of a project in one style. It changes how the code looks, and never what it does.

Every .cvl file of the project is formatted, or only the files that you name. The style has no settings: two
spaces, lines of at most 120 characters, each entry of a table on a line of its own, and the `=` of the
parameters of a resource aligned. A list of plain values, such as `{ \"nginx\", \"curl\" }`, can be on one line. A file with a mistake in it stays as it is.

With --check, nothing is written, and the exit status is 1 if a file is not formatted, for CI.
`-` formats what it reads from its input and prints the result, for editors.";

#[derive(Args)]
pub struct Command {
    /// Files, to format only these, a project's folder, or `-` for the input
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    /// Only say which files are not formatted
    #[arg(long)]
    check: bool,
}

pub fn run(command: Command) -> Result<bool> {
    if command.paths.iter().any(|path| path.as_os_str() == "-") {
        if command.paths.len() > 1 {
            bail!("`-` cannot be used together with files");
        }
        return input(command.check);
    }
    let files = files(&command.paths)?;
    let (mut changed, mut failed) = (0, 0);
    for (name, file) in &files {
        match one(name, file, command.check) {
            Ok(false) => {}
            Ok(true) => {
                changed += 1;
                let what = if command.check {
                    "not formatted:"
                } else {
                    "formatted:"
                };
                say!("{} {name}", output::paint(Stream::Out, Color::Bold, what));
            }
            Err(e) => {
                failed += 1;
                complain!("{} {e:#}", output::error());
            }
        }
    }
    let total = match files.len() {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    let rest = if failed > 0 {
        format!(", {failed} with mistakes")
    } else {
        String::new()
    };
    match command.check {
        true => say!("{changed} of {total} not formatted{rest}"),
        false => say!("{changed} of {total} changed{rest}"),
    }
    Ok(failed == 0 && !(command.check && changed > 0))
}

/// The files to format, each with the name to show.
fn files(paths: &[PathBuf]) -> Result<Vec<(String, PathBuf)>> {
    let mut files = vec![];
    for path in paths {
        if !path.is_dir() {
            // A new file would take the place of a link.
            let file = path
                .canonicalize()
                .with_context(|| path.display().to_string())?;
            files.push((path.display().to_string(), file));
            continue;
        }
        let project = Target::open(path.clone())?.project;
        for file in files_below(&project.base)? {
            let is_code = file.extension().is_some_and(|e| e == EXTENSION);
            // What a link leads to is formatted where it is, if that is in the project.
            if is_code && !file.is_symlink() {
                files.push((project.relative(&file), file));
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    files.retain(|(_, file)| seen.insert(file.clone()));
    Ok(files)
}

/// Format one file, and return whether that changes it.
fn one(name: &str, file: &Path, check: bool) -> Result<bool> {
    let old = fs::read_to_string(file).with_context(|| name.to_string())?;
    let new = style(name, &old)?;
    if new != old && !check {
        output::replace_file(file, new.as_bytes(), 0o644)?;
    }
    Ok(new != old)
}

fn input(check: bool) -> Result<bool> {
    let mut old = String::new();
    std::io::stdin()
        .read_to_string(&mut old)
        .context("reading the input")?;
    let new = style("input", &old)?;
    if !check {
        output::data(new.as_bytes())?;
    }
    Ok(!check || new == old)
}

fn style(name: &str, code: &str) -> Result<String> {
    // First with the parser that runs the code, for the same messages as everywhere.
    syntax(name, code).map_err(anyhow::Error::msg)?;
    format(code).with_context(|| format!("{name}: cannot be formatted"))
}
