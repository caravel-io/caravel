//! `caravel lint`: find what is wrong in code on every host.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use clap::Args;

use super::module::TokenFile;
use crate::config;
use crate::docs::{self, BOOK};
use crate::engine::{self, Gathered, Options, Purpose};
use crate::module::git::git;
use crate::module::pages::Pages;
use crate::output::{self, Color, Stream};
use crate::project::{CONFIG_FILE, EXTENSION, Project, files_below};
use crate::secrets;
use crate::template;
use crate::uplink::access::use_token_file;

/// The usual extension for templates.
pub const TEMPLATE: &str = "tmpl";

/// How long one manifest may take, for one host. Code that is not trusted yet, such as in a pull request, must
/// not keep CI busy without end. Most take milliseconds.
const PATIENCE: Duration = Duration::from_secs(30);

pub const HELP: &str = "Find mistakes in code that are the same on every host. It needs no host, no server and no root.

Every .cvl and .tmpl file of the project must parse. Then every .cvl file is run, without looking at or
changing the system. This finds a parameter that does not exist, a value of the wrong type, an undefined
variable, or a missing file. What depends on the host is not checked: a file whose name the code puts
together, such as `require(\"data/\" .. facts.network.hostname)`, `error` and `assert`. For that, there is
`caravel validate`.

The examples of your own modules are run too. Pages of theirs that are out of date, values still
waiting to be encrypted, changes to who can read them that are not applied yet, and an outdated Caravel.lock are errors. A module in Rust
without a repository of its own is a warning, as hosts get its program from a release.

Name manifests to run only those, and what they require: `caravel lint manifests/role/web.cvl`.
So that a mistake cannot keep a computer busy, a manifest may take 30 seconds and 512 MB of memory.";

#[derive(Args)]
pub struct Command {
    /// Manifests, to run only these, or a project's folder
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    #[command(flatten)]
    token: TokenFile,
}

/// What someone named: a project, or one manifest in it.
pub(super) struct Target {
    pub path: PathBuf,
    pub project: Project,
}

impl Target {
    pub fn open(path: PathBuf) -> Result<Self> {
        let project = Project::open(&path)?;
        // From any folder of a project, check all of it.
        let project = match project.entry {
            None => Project::open(&project.base)?,
            Some(_) => project,
        };
        Ok(Self { path, project })
    }

    /// Only this manifest, and not the whole project.
    pub fn manifest(&self) -> Option<&PathBuf> {
        (self.project.entry.as_ref()).filter(|_| !self.path.is_dir())
    }
}

pub fn run(command: Command) -> Result<bool> {
    use_token_file(command.token.token_file);
    let targets = (command.paths.into_iter().map(Target::open)).collect::<Result<Vec<_>>>()?;
    let problems = lint(&targets)?;
    for problem in &problems {
        complain!("{} {problem}", output::error());
    }
    if problems.is_empty() {
        for target in &targets {
            let fine = output::paint(Stream::Out, Color::Green, "no mistakes");
            say!("{fine} found in {}", target.path.display());
        }
    }
    Ok(problems.is_empty())
}

/// What is wrong on every host.
pub(super) fn lint(targets: &[Target]) -> Result<Vec<String>> {
    let mut problems = vec![];
    let mut seen = BTreeSet::new();
    for target in targets {
        let project = &target.project;
        if !project.configured && !target.path.is_dir() {
            problems.extend((project.entry.iter()).filter_map(|e| file_syntax(project, e).err()));
        } else if seen.insert(&project.base) {
            let what = project.base.display().to_string();
            problems.extend(limited(&what, || check_project(project))?);
        }
    }
    if !problems.is_empty() {
        return Ok(problems);
    }
    let facts = engine::gather(&[config::read()?.facts_dir()], None)?;
    let mut examples_of = BTreeSet::new();
    for target in targets {
        let project = &target.project;
        let files = match target.manifest() {
            Some(manifest) => vec![manifest.clone()],
            None => files_to_run(project)?,
        };
        problems.extend(run_all(project, &files, &facts)?);
        if examples_of.insert(&project.base) {
            if !project.events.is_empty() {
                let run = || engine::run_events(project, &facts, options(true));
                problems.extend(limited("[events] in Caravel.toml", run)?.error);
            }
            problems.extend(run_examples(project, &facts)?);
        }
    }
    // Several files can have the same mistake, if it is in one that all of them require.
    let mut seen = BTreeSet::new();
    problems.retain(|problem| seen.insert(problem.clone()));
    Ok(problems)
}

/// Run each of these files, unless another one did.
fn run_all(project: &Project, files: &[PathBuf], facts: &Gathered) -> Result<Vec<String>> {
    // Files that ran as part of another one, and of those, the ones where that went well.
    let mut loaded = BTreeSet::new();
    let mut fine = BTreeSet::new();
    let mut alone = vec![];
    let first = files
        .iter()
        .filter(|file| project.entry.as_ref() == Some(file));
    let others = files
        .iter()
        .filter(|file| project.entry.as_ref() != Some(file));
    for file in first.chain(others) {
        if loaded.contains(file) {
            continue;
        }
        let run = || engine::run_file(project, file, facts, options(true));
        let report = limited(&project.relative(file), run)?;
        if report.error.is_none() {
            fine.extend(report.loaded.iter().cloned());
        }
        loaded.extend(report.loaded);
        alone.extend(report.error.map(|error| (file, error)));
    }
    // A file may have run by itself before the one that it counts on.
    alone.retain(|(file, _)| !fine.contains(*file));
    Ok(alone.into_iter().map(|(_, error)| error).collect())
}

/// The files of a project to run. Those in the folders of its modules are not among them: resources
/// need parameters, so their examples are run instead. Nor are the events, which run on their own, and other projects.
fn files_to_run(project: &Project) -> Result<Vec<PathBuf>> {
    if project.modules.own.is_some() {
        return Ok(project.entry.iter().cloned().collect());
    }
    let mut apart = vec![];
    for name in project.modules.local() {
        let folder = project.modules.folder(name)?;
        apart.extend(folder.and_then(|folder| folder.canonicalize().ok()));
    }
    let mut files = vec![];
    for file in files_below(&project.base)? {
        if file.extension().is_none_or(|e| e != EXTENSION) {
            continue;
        }
        // As `require` knows it.
        let file = file.canonicalize()?;
        let mut folders = (file.ancestors().skip(1)).take_while(|folder| *folder != project.base);
        let elsewhere = !file.starts_with(&project.base)
            || folders.any(|folder| {
                apart.iter().any(|a| a == folder) || folder.join(CONFIG_FILE).is_file()
            });
        let is_event = project.events.all().any(|event| *event == file);
        if !elsewhere && !is_event {
            files.push(file);
        }
    }
    Ok(files)
}

/// Do something, and end this program if it takes too long. Lua can also be busy where it cannot be
/// interrupted, such as in `string.find`.
pub(super) fn limited<T>(what: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
    let (done, wait) = mpsc::channel::<()>();
    let what = what.to_string();
    let watch = move || {
        if wait.recv_timeout(PATIENCE) == Err(RecvTimeoutError::Timeout) {
            let error = output::error();
            complain!(
                "{error} {what} takes more than {} s, so this stopped it; is there a loop that never ends?",
                PATIENCE.as_secs()
            );
            std::process::exit(1);
        }
    };
    let watch = thread::Builder::new().spawn(watch);
    watch.context("starting a thread")?;
    let result = work();
    drop(done);
    result
}

/// To find mistakes, and with `loose` only those that are the same on every host.
pub(super) fn options(loose: bool) -> Options {
    Options {
        purpose: Purpose::Validate,
        loose,
        ..Options::default()
    }
}

/// What is wrong with a project, found without running any of it.
fn check_project(project: &Project) -> Result<Vec<String>> {
    let mut problems = vec![];
    // Files that nothing requires on this machine must still parse.
    for file in files_below(&project.base)? {
        if (file.extension()).is_some_and(|e| e == EXTENSION || e == TEMPLATE) {
            problems.extend(file_syntax(project, &file).err());
        }
    }
    problems.extend(project.modules.check_lock().err().map(|e| format!("{e:#}")));
    let server = project.server.as_ref().map(|at| at.server());
    problems.extend(
        server
            .and_then(Result::err)
            .map(|e| format!("[server] in {CONFIG_FILE}: {e:#}")),
    );
    problems.extend(secrets::problems(&project.base, &project.secrets)?);
    if project.base.join(secrets::SECRETS_FILE).exists() {
        // Some templates for `.gitignore` have this name, and without the file nobody can change the secrets.
        let ignored = git(
            &project.base,
            &["check-ignore", "-q", secrets::SECRETS_FILE],
        );
        if ignored.is_ok() {
            problems.push(format!(
                "git ignores {0}, which has to be committed and holds no secrets: add `!{0}` to .gitignore",
                secrets::SECRETS_FILE
            ));
        }
        // A mistake is one of the problems above.
        let files = secrets::secret_files(&project.base)?;
        for doubt in project.secrets.doubts(&files).unwrap_or_default() {
            complain!(
                "{} {}",
                output::warning(),
                output::plain(&doubt, usize::MAX)
            );
        }
    }
    for name in project.modules.local() {
        match project.modules.open(name) {
            Err(e) => problems.push(format!("{e:#}")),
            Ok(module) if Pages::of(&module)?.are_stale() => problems.push(format!(
                "the documentation of {name} is out of date: run `caravel module build {name}`"
            )),
            Ok(module) => {
                if module.program.is_some() && project.modules.own.as_deref() != Some(name) {
                    complain!(
                        "{} {name} has code in Rust, but no repository of its own. Hosts that get this \
                         project from git will not have its binary: see {BOOK}guide/deploying-modules/",
                        output::warning()
                    );
                }
            }
        }
    }
    Ok(problems)
}

/// Whether a manifest or template parses.
fn file_syntax(project: &Project, file: &Path) -> Result<(), String> {
    let name = project.relative(file);
    let code = fs::read_to_string(file).map_err(|e| format!("{name}: {e}"))?;
    let code = match file.extension().is_some_and(|e| e == TEMPLATE) {
        true => template::compile(&code).map_err(|e| format!("{name}: {e}"))?,
        false => code,
    };
    syntax(&name, &code)
}

/// Whether code parses. Nothing of it runs.
pub(super) fn syntax(name: &str, code: &str) -> Result<(), String> {
    let parsed = mlua::Lua::new()
        .load(code)
        .set_name(format!("@{name}"))
        .into_function();
    parsed.map(drop).map_err(|e| e.to_string())
}

/// Run the examples in the documentation of the project's own modules, which people copy.
fn run_examples(project: &Project, facts: &Gathered) -> Result<Vec<String>> {
    let mut problems = vec![];
    let example = Options {
        purpose: Purpose::Example,
        ..options(false)
    };
    for name in project.modules.local() {
        let module = project.modules.open(name)?;
        for kind in module.kinds() {
            let name = format!("the example of {}", kind.name);
            for code in docs::examples(kind) {
                let run = || engine::run_code(project, &name, &code, facts, example.clone());
                let report = limited(&name, run)?;
                problems.extend(report.error);
            }
        }
    }
    Ok(problems)
}
