//! `caravel project`: start a code directory and check code without running it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

use super::FactsDir;
use crate::engine::{self, EXTENSION, Options};
use crate::project::{CONFIG_FILE, Project};
use crate::secrets;
use crate::template;

/// The usual extension for templates.
const TEMPLATE: &str = "tmpl";

#[derive(Subcommand)]
pub enum Command {
    /// Create Caravel.toml, init.cvl and a data directory
    Init {
        /// Where to create them
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Check code for mistakes without looking at or changing the system
    #[command(
        long_about = "Check code for mistakes without looking at or changing the system.

Every .cvl and .tmpl file must parse. The entrypoint is then run with each
declaration's parameters checked and nothing applied. Only the branches this
machine's facts lead to are run, and resource properties such as `owner` are nil.
Values still waiting to be encrypted and an outdated secrets.lock are errors too."
    )]
    Validate {
        /// A .cvl manifest, or a Caravel code directory
        path: PathBuf,
        #[command(flatten)]
        facts: FactsDir,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::Init { dir } => init(&dir),
        Command::Validate { path, facts } => validate(&path, facts.facts_dirs),
    }
}

fn init(dir: &Path) -> Result<bool> {
    let files = [
        (
            CONFIG_FILE.to_string(),
            format!(
                "entrypoint = \"init.{EXTENSION}\"\ncaravel = \">={}.{}\"\n",
                env!("CARGO_PKG_VERSION_MAJOR"),
                env!("CARGO_PKG_VERSION_MINOR")
            ),
        ),
        (
            format!("init.{EXTENSION}"),
            "-- Preview with: caravel apply . --check --diff\n\
             local data = require(\"data/common\")\n\
             caravel.core.File{ path = \"/tmp/caravel-hello\", content = data.greeting .. \"\\n\" }\n"
                .to_string(),
        ),
        (
            format!("data/common.{EXTENSION}"),
            "-- Values every host shares. A file named data/<hostname>.cvl is for one host.\n\
             return {\n  greeting = \"ahoy\",\n}\n"
                .to_string(),
        ),
    ];
    // Check both before writing either.
    for (name, _) in &files {
        if dir.join(name).exists() {
            bail!("{} already exists", dir.join(name).display());
        }
    }
    let data = dir.join("data");
    fs::create_dir_all(&data).with_context(|| format!("creating {}", data.display()))?;
    for (name, contents) in files {
        let path = dir.join(name);
        fs::File::create_new(&path)
            .and_then(|mut f| f.write_all(contents.as_bytes()))
            .with_context(|| format!("writing {}", path.display()))?;
        println!("created {}", path.display());
    }
    Ok(true)
}

fn validate(path: &Path, facts_dirs: Vec<PathBuf>) -> Result<bool> {
    let project = Project::open(path)?;
    let mut ok = true;
    // Files that nothing requires on this machine must still parse.
    if path.is_dir() {
        let lua = mlua::Lua::new();
        for file in manifests(&project.base)? {
            let mut code = fs::read_to_string(&file)?;
            // Templates are checked even if nothing on this machine uses them.
            if file.extension().is_some_and(|e| e == TEMPLATE) {
                match template::compile(&code) {
                    Ok(compiled) => code = compiled,
                    Err(e) => {
                        eprintln!("error: {}: {e}", project.relative(&file));
                        ok = false;
                        continue;
                    }
                }
            }
            let name = format!("@{}", project.relative(&file));
            if let Err(e) = lua.load(code).set_name(name).into_function() {
                eprintln!("error: {e}");
                ok = false;
            }
        }
    }
    if ok {
        let options = Options {
            check: true,
            validate_only: true,
            facts_dirs,
            ..Options::default()
        };
        if let Some(error) = engine::apply(path, options)?.error {
            eprintln!("error: {error}");
            ok = false;
        }
    }
    for problem in secrets::problems(&project.base, &project.secrets)? {
        eprintln!("error: {problem}");
        ok = false;
    }
    if ok {
        println!("{} is valid", path.display());
    }
    Ok(ok)
}

/// Every .cvl and .tmpl file below `dir`, skipping hidden folders and symlinked ones.
fn manifests(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            found.extend(manifests(&path)?);
        } else if path
            .extension()
            .is_some_and(|e| e == EXTENSION || e == TEMPLATE)
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}
