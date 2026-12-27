//! `caravel validate`: check code without looking at the system.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Args;

use super::FactsDir;
use crate::docs;
use crate::engine::{self, Gathered, Options};
use crate::module::pages::Pages;
use crate::output;
use crate::project::{EXTENSION, Project, files_below};
use crate::secrets;
use crate::template;

/// The usual extension for templates.
pub const TEMPLATE: &str = "tmpl";

pub const HELP: &str = "Check code for mistakes without looking at or changing the system.

Every .cvl and .tmpl file of the project must parse. Then init.cvl is run, if there is one, with
each declaration's parameters checked and nothing applied. Caravel cannot tell which other files
are manifests. Name those to run them instead of init.cvl: `caravel validate hosts/*.cvl`. Only
the branches that this machine's facts lead to are run, or those of another host with --facts.
Resource properties such as `owner` are nil.

The examples of your own modules are run too. Pages of theirs that are out of date, values still
waiting to be encrypted, and an outdated secrets.lock or Caravel.lock are errors.";

#[derive(Args)]
pub struct Command {
    /// Manifests, or a project's folder
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    /// Only check what is the same on every machine, without running any code
    #[arg(long)]
    no_run: bool,
    /// Check as if on the host whose facts are in this file, made there with
    /// `caravel facts --output json`. It holds custom facts too, so --facts-dir is not
    /// used
    #[arg(long = "facts", value_name = "FILE", conflicts_with = "no_run")]
    facts_file: Option<PathBuf>,
    #[command(flatten)]
    facts: FactsDir,
}

pub fn run(command: Command) -> Result<bool> {
    let projects = command
        .paths
        .iter()
        .map(|path| {
            let project = Project::open(path)?;
            // From any folder of a project, check all of it.
            match project.entry {
                None => Project::open(&project.base),
                Some(_) => Ok(project),
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let mut problems = vec![];
    let mut seen = BTreeSet::new();
    for (project, path) in projects.iter().zip(&command.paths) {
        if !project.configured && !path.is_dir() {
            problems.extend(
                project
                    .entry
                    .iter()
                    .filter_map(|e| syntax(project, e).err()),
            );
        } else if seen.insert(&project.base) {
            problems.extend(check_project(project)?);
        }
    }

    let mut ran = false;
    if problems.is_empty() && !command.no_run {
        let facts = engine::gather(&command.facts.facts_dirs, command.facts_file.as_deref())?;
        let mut examples_of = BTreeSet::new();
        for project in &projects {
            if let Some(entry) = &project.entry {
                let report = engine::run_file(project, entry, &facts, options())?;
                problems.extend(report.error);
                ran = true;
            }
            if examples_of.insert(&project.base) {
                problems.extend(run_examples(project, &facts)?);
                ran |= project.modules.own.is_some();
            }
        }
    }
    for problem in &problems {
        complain!("{} {problem}", output::error());
    }
    if !problems.is_empty() {
        return Ok(false);
    }
    for path in &command.paths {
        say!("{} is valid", path.display());
    }
    if !ran && !command.no_run {
        say!(
            "no manifest was run, as there is no init.{EXTENSION}; to check yours fully, name them: \
             `caravel validate hosts/*.{EXTENSION}`"
        );
    }
    Ok(true)
}

fn options() -> Options {
    Options {
        check: true,
        validate_only: true,
        ..Options::default()
    }
}

/// What is wrong with a project, found without running any of it.
fn check_project(project: &Project) -> Result<Vec<String>> {
    let mut problems = vec![];
    // Files that nothing requires on this machine must still parse.
    for file in files_below(&project.base)? {
        if (file.extension()).is_some_and(|e| e == EXTENSION || e == TEMPLATE) {
            problems.extend(syntax(project, &file).err());
        }
    }
    problems.extend(project.modules.check_lock().err().map(|e| format!("{e:#}")));
    problems.extend(secrets::problems(&project.base, &project.secrets)?);
    for name in project.modules.local() {
        match project.modules.open(name) {
            Err(e) => problems.push(format!("{e:#}")),
            Ok(module) if Pages::of(&module)?.are_stale() => problems.push(format!(
                "the documentation of {name} is out of date: run `caravel module build {name}`"
            )),
            Ok(_) => {}
        }
    }
    Ok(problems)
}

/// Whether a manifest or template parses.
fn syntax(project: &Project, file: &Path) -> Result<(), String> {
    let name = project.relative(file);
    let code = fs::read_to_string(file).map_err(|e| format!("{name}: {e}"))?;
    let code = match file.extension().is_some_and(|e| e == TEMPLATE) {
        true => template::compile(&code).map_err(|e| format!("{name}: {e}"))?,
        false => code,
    };
    let parsed = mlua::Lua::new()
        .load(code)
        .set_name(format!("@{name}"))
        .into_function();
    parsed.map(drop).map_err(|e| e.to_string())
}

/// Run the examples in the documentation of the project's own modules, which people copy.
fn run_examples(project: &Project, facts: &Gathered) -> Result<Vec<String>> {
    let mut problems = vec![];
    for name in project.modules.local() {
        let module = project.modules.open(name)?;
        for resource in &module.resources {
            let name = format!("the example of {}", resource.kind.name);
            for code in docs::examples(&resource.kind) {
                let report = engine::run_code(project, &name, &code, facts, options())?;
                problems.extend(report.error);
            }
        }
    }
    Ok(problems)
}
