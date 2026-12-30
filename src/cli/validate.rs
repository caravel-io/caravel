//! `caravel validate`: check code without looking at the system.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages as protocol;
use clap::Args;

use super::FactsDir;
use crate::config::Server;
use crate::docs::{self, BOOK};
use crate::engine::{self, Gathered, Options, Purpose};
use crate::module::pages::Pages;
use crate::output::{self, Color, Stream};
use crate::project::{CONFIG_FILE, EXTENSION, Project, files_below};
use crate::secrets;
use crate::template;
use crate::uplink;

/// The usual extension for templates.
pub const TEMPLATE: &str = "tmpl";

/// How long one manifest may take, for one host. Code that is not trusted yet, such as in a pull request, must
/// not keep CI busy without end. Most take milliseconds.
const PATIENCE: Duration = Duration::from_secs(30);

pub const HELP: &str = "Check code for mistakes without looking at or changing the system.

Every .cvl and .tmpl file of the project must parse. Then every .cvl file is run, without applying
anything. This finds what is wrong on every host, such as a parameter that does not exist, a value of the
wrong type, an undefined variable, or a missing file. What depends on the host is not checked: a file
whose name the code puts together, such as `require(\"data/\" .. facts.network.hostname)`, `error` and `assert`.

With the facts of your hosts, from --server or --facts, each host is also checked fully: everything in the
manifest that its agent applies must work there. For a host without one in its facts, that is init.cvl.

Name manifests to check only those, and what they require: `caravel validate manifests/role/web.cvl`.
Properties that a resource always has are an empty list,
the text (unknown), the number 1 or false, or what the parameter of that name is; others are nil.

The examples of your own modules are run too. Pages of theirs that are out of date, values still
waiting to be encrypted, and an outdated secrets.lock or Caravel.lock are errors. A module in Rust
without a repository of its own is a warning, as hosts get its program from a release.

So that a mistake cannot keep a computer busy, a manifest may take 30 seconds and 512 MB of memory for each
host. `caravel apply` has no such limits.";

#[derive(Args)]
pub struct Command {
    /// Manifests, to run only these, or a project's folder
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    /// Only check what is the same on every machine, without running any code
    #[arg(long)]
    no_run: bool,
    /// Check as if on the host whose facts are in this file, made there with
    /// `caravel facts --output json`. Repeat it to check for several hosts, or name a folder to
    /// use every .json file in it. These hold custom facts too, so --facts-dir is not used
    #[arg(long = "facts", value_name = "FILE", conflicts_with = "no_run")]
    facts_files: Vec<PathBuf>,
    #[command(flatten)]
    facts: FactsDir,
    /// Check the code for the hosts of your caravel-server instead of for this machine, and say on
    /// which it would fail. This finds mistakes in code that only runs on some hosts, such as those
    /// with another system. It uses the facts that each host last reported; nothing runs on the
    /// hosts, and your code is not sent anywhere
    #[arg(long, value_name = "HOST", conflicts_with_all = ["no_run", "facts_files"])]
    server: Option<String>,
    /// With --server, its port
    #[arg(long, requires = "server", default_value_t = protocol::PORT)]
    port: u16,
    /// With --server, check only for these hosts, such as those with the role that you check.
    /// Separate several with commas; `web*` is every host whose name starts with `web`
    #[arg(long, requires = "server", value_name = "NAMES", value_delimiter = ',')]
    hosts: Vec<String>,
    /// With --server, the file with your access token, if it is not ~/.config/caravel/token, or - to
    /// read it from standard input. An admin makes one with `caravel-server tokens add`. It is also
    /// used to download modules that a caravel-server keeps
    #[arg(long, value_name = "FILE")]
    token_file: Option<PathBuf>,
}

pub fn run(command: Command) -> Result<bool> {
    uplink::access::use_token_file(command.token_file);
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
            let what = project.base.display().to_string();
            problems.extend(limited(&what, || check_project(project))?);
        }
    }

    let mut hosts = vec![];
    if problems.is_empty() && !command.no_run {
        hosts = match (&command.server, command.facts_files.is_empty()) {
            (Some(host), _) => {
                let server = Server {
                    host: host.clone(),
                    port: command.port,
                    // This only asks, and sends nothing about this machine.
                    package_info: false,
                    orchestration: false,
                };
                let sent = uplink::facts::ask(&server, &command.hosts)?;
                let mut hosts = vec![];
                for (name, facts) in sent {
                    // One host with strange facts must not keep the others from being checked.
                    match Gathered::sent(facts) {
                        Ok(facts) => hosts.push((Some(name), facts)),
                        Err(e) => problems.push(format!("{name}: its facts cannot be used: {e}")),
                    }
                }
                hosts
            }
            (None, true) => vec![(None, engine::gather(&command.facts.dirs()?, None)?)],
            (None, false) => read_hosts(&command.facts_files)?,
        };
        let all = (projects.iter().zip(&command.paths))
            .map(|(project, path)| match path.is_dir() {
                true => files_to_run(project),
                // Only what was named.
                false => Ok(project.entry.iter().cloned().collect()),
            })
            .collect::<Result<Vec<_>>>()?;
        // Most mistakes are the same for every host.
        let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (name, facts) in &hosts {
            let mut examples_of = BTreeSet::new();
            let mut wrong = vec![];
            for ((project, files), path) in projects.iter().zip(&all).zip(&command.paths) {
                // With the facts of a host, what it applies must work there. All else must only be right on some host.
                let own = facts.manifest().filter(|_| name.is_some() && path.is_dir());
                let own = own.map(|manifest| project.base.join(manifest));
                if let Some(own) = own.as_ref().filter(|own| !files.contains(own)) {
                    wrong.push(format!(
                        "its agent applies {}, which is not in this project",
                        project.relative(own)
                    ));
                }
                let first = own.or_else(|| project.entry.clone());
                let first = files.iter().filter(|file| first.as_ref() == Some(file));
                let others = files
                    .iter()
                    .filter(|file| !first.clone().any(|f| f == *file));
                // Files that ran as part of another one, and of those, the ones where that went well.
                let mut loaded = BTreeSet::new();
                let mut fine = BTreeSet::new();
                let mut alone = vec![];
                for file in first.clone().chain(others) {
                    if loaded.contains(file) {
                        continue;
                    }
                    let what = project.relative(file);
                    let strict = name.is_some() && first.clone().any(|f| f == file);
                    let run = || engine::run_file(project, file, facts, options(!strict));
                    let report = limited(&what, run)?;
                    if report.error.is_none() {
                        fine.extend(report.loaded.iter().cloned());
                    }
                    loaded.extend(report.loaded);
                    alone.extend(report.error.map(|error| (file, error)));
                }
                // A file may have run by itself before the one that it counts on.
                alone.retain(|(file, _)| !fine.contains(*file));
                wrong.extend(alone.into_iter().map(|(_, error)| error));
                if examples_of.insert(&project.base) {
                    if !project.events.is_empty() {
                        let run = || engine::run_events(project, facts, options(name.is_none()));
                        wrong.extend(limited("[events] in Caravel.toml", run)?.error);
                    }
                    wrong.extend(run_examples(project, facts)?);
                }
            }
            for problem in wrong {
                // Several files can have the same mistake, if it is in one that all of them require.
                let of = found.entry(problem).or_default();
                of.extend(name.as_deref().filter(|name| !of.contains(name)));
            }
        }
        problems.extend(found.into_iter().map(|(problem, of)| match of.is_empty() {
            true => problem,
            false => format!("{}: {problem}", some_of(&of)),
        }));
    }
    for problem in &problems {
        complain!("{} {problem}", output::error());
    }
    if !problems.is_empty() {
        return Ok(false);
    }
    // Without the facts of a host, this is not about any.
    let names: Vec<&String> = hosts.iter().filter_map(|(name, _)| name.as_ref()).collect();
    let of = match names.is_empty() {
        true => String::new(),
        false => format!(" for {}", some_of(&names)),
    };
    for path in &command.paths {
        let valid = output::paint(Stream::Out, Color::Green, "valid");
        say!("{} is {valid}{of}", path.display());
    }
    Ok(true)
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
fn limited<T>(what: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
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

/// Names in a sentence, but not a thousand of them.
fn some_of(names: &[impl AsRef<str>]) -> String {
    let shown = if names.len() > 10 { 5 } else { names.len() };
    let list: Vec<&str> = names[..shown].iter().map(AsRef::as_ref).collect();
    match names.len() - shown {
        0 => list.join(", "),
        more => format!("{} and {more} more hosts", list.join(", ")),
    }
}

/// The facts in these files and folders, with the name of each host.
fn read_hosts(paths: &[PathBuf]) -> Result<Vec<(Option<String>, Gathered)>> {
    let mut files = vec![];
    for path in paths {
        if !path.is_dir() {
            files.push(path.clone());
            continue;
        }
        let context = || format!("listing {}", path.display());
        let listed = fs::read_dir(path).with_context(context)?;
        let mut listed = (listed.map(|entry| Ok(entry?.path()))).collect::<Result<Vec<_>>>()?;
        listed.retain(|file| file.extension().is_some_and(|e| e == "json"));
        if listed.is_empty() {
            bail!(
                "there is no .json file in {}; make one on a host with `caravel facts --output json`",
                path.display()
            );
        }
        listed.sort();
        files.extend(listed);
    }
    let read = |file: PathBuf| {
        let facts = engine::gather(&[], Some(&file))?;
        let name = Some(facts.hostname()).filter(|name| !name.is_empty());
        Ok((name.or_else(|| Some(file.display().to_string())), facts))
    };
    files.into_iter().map(read).collect()
}

fn options(loose: bool) -> Options {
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
