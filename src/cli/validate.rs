//! `caravel validate`: check that code works on hosts, by their facts.

use std::collections::BTreeMap;
use std::fs;
use std::num::NonZero;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use clap::Args;

use super::FactsDir;
use super::lint::{Target, limited, lint, options};
use super::module::TokenFile;
use crate::engine::{self, Gathered};
use crate::module::hosted::Named;
use crate::output::{self, Color, Stream};
use crate::uplink;
use crate::uplink::access::use_token_file;

/// How many different mistakes are shown. After that, there is enough to do.
const MOST_SHOWN: usize = 20;

pub const HELP: &str = "Check that code works on your hosts, without looking at or changing any system.

This begins with what `caravel lint` does. Then it runs the manifest of each host with the facts of that host, and
everything in it must work there: a missing data file for one host is an error, and so are `error` and `assert`. The
manifest is the one that the agent of the host applies, or init.cvl if its facts name none.

Which hosts these are:
- On a host whose agent applies a manifest of this project: this host.
- Elsewhere, if Caravel.toml has a [server]: all hosts of that caravel-server that your access token may read. It
  sends the facts that each host last reported. Nothing runs on the hosts, and your code is not sent anywhere.
- Otherwise: this machine, with init.cvl.

--hosts and --server ask the server on every machine, and --facts takes the facts from files. If the server
cannot be reached, this fails. `caravel lint` needs none.

Name a manifest to check only that one, as in `caravel validate manifests/role/web.cvl`. From a server, that is for the
hosts that apply it, or for those in --hosts. Properties that a resource always has are an empty list, the text
(unknown), the number 1 or false, or what the parameter of that name is; others are nil.

A manifest may take 30 seconds and 512 MB of memory for each host. `caravel apply` has no such limits.";

#[derive(Args)]
pub struct Command {
    /// Manifests, to check only these, or a project's folder
    #[arg(default_value = ".")]
    paths: Vec<PathBuf>,
    /// Check only these hosts of the server. Separate several with commas; `web*` is every host whose name
    /// starts with `web`
    #[arg(long, value_name = "HOSTS", value_delimiter = ',')]
    hosts: Vec<String>,
    #[command(flatten)]
    server: Named,
    /// Check for the host whose facts are in this file, made there with
    /// `caravel facts --output json`. Repeat it to check for several hosts, or name a folder to
    /// use every .json file in it. These hold custom facts too, so --facts-dir is not used
    #[arg(long = "facts", value_name = "FILE", conflicts_with_all = ["server", "hosts"])]
    facts_files: Vec<PathBuf>,
    #[command(flatten)]
    facts: FactsDir,
    /// Also list the hosts, with the manifest of each
    #[arg(long, short)]
    verbose: bool,
    #[command(flatten)]
    token: TokenFile,
}

/// A host to check for.
struct Host {
    name: String,
    facts: Gathered,
}

/// The hosts to check for, and how to call them all.
struct Hosts {
    list: Vec<Host>,
    of: String,
    /// They are all that a server has, and nobody named them.
    all: bool,
    /// Hosts whose facts cannot be used, with the reason. They must not keep the others from being checked.
    strange: Vec<(String, String)>,
}

pub fn run(command: Command) -> Result<bool> {
    use_token_file(command.token.token_file.clone());
    let targets = (command.paths.iter().cloned().map(Target::open)).collect::<Result<Vec<_>>>()?;
    let problems = lint(&targets)?;
    if !problems.is_empty() {
        for problem in &problems {
            complain!("{} {problem}", output::error());
        }
        return Ok(false);
    }
    let began = Instant::now();
    let verbose = command.verbose;
    let hosts = find_hosts(command, &targets)?;

    // What to run for each host. Those with nothing are no mistake, as a server can have hosts of several projects.
    let (mut jobs, mut idle) = (vec![], vec![]);
    for host in &hosts.list {
        let manifests: Vec<_> = (targets.iter())
            .filter_map(|target| Some((target, wanted(target, host, hosts.all)?)))
            .collect();
        match manifests.is_empty() {
            true => idle.push(host.name.as_str()),
            false => jobs.push((host, manifests)),
        }
    }
    if jobs.is_empty() && hosts.strange.is_empty() {
        bail!(
            "nothing to check: {}. Name one, as in `caravel validate manifests/role/web.cvl{}`, or use `caravel lint`",
            match hosts.list.as_slice() {
                [host] => format!(
                    "{} applies no manifest of this project that is known here",
                    host.name
                ),
                _ => "no host applies a manifest of this project that is known here".into(),
            },
            if hosts.all { " --hosts HOSTS" } else { "" }
        );
    }
    let some = |names: &[&str]| match verbose {
        true => names.join(", "),
        false => some_of(names),
    };
    let what: Vec<String> = targets.iter().map(shown).collect();
    let whom = match jobs.as_slice() {
        [(host, _)] if hosts.strange.is_empty() => host.name.clone(),
        _ => format!("{} hosts{}", jobs.len() + hosts.strange.len(), hosts.of),
    };
    say!("validating {} for {whom}", what.join(", "));
    if !idle.is_empty() {
        say!("left out, as they apply nothing of it: {}", some(&idle));
    }
    if verbose {
        for (host, manifests) in &jobs {
            let names: Vec<String> = (manifests.iter())
                .map(|(target, manifest)| target.project.relative(manifest))
                .collect();
            say!("{}: {}", host.name, names.join(", "));
        }
    }

    // Most mistakes are the same for every host.
    let mut found: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut failed = hosts.strange.len();
    for (name, problem) in &hosts.strange {
        found.entry(problem.clone()).or_default().push(name);
    }
    let results = at_once(&jobs, |(host, manifests)| {
        let mut wrong = vec![];
        for (target, manifest) in manifests {
            wrong.extend(check(target, manifest, &host.facts)?);
        }
        Ok(wrong)
    })?;
    for ((host, _), mut wrong) in jobs.iter().zip(results) {
        failed += usize::from(!wrong.is_empty());
        wrong.sort();
        wrong.dedup();
        for problem in wrong {
            found.entry(problem).or_default().push(&host.name);
        }
    }
    for (problem, of) in found.iter().take(MOST_SHOWN) {
        complain!("{} {}: {problem}", output::error(), some(of));
    }
    if found.len() > MOST_SHOWN {
        complain!("and {} more errors", found.len() - MOST_SHOWN);
    }
    let time = output::duration(u64::try_from(began.elapsed().as_millis())?);
    let valid = output::paint(Stream::Out, Color::Green, "valid");
    let count = jobs.len() + hosts.strange.len();
    match (failed, jobs.as_slice()) {
        (0, [(host, _)]) => say!("{} is {valid}", host.name),
        (0, _) => say!("{count} hosts are {valid} in {time}"),
        _ if count == 1 => {}
        _ => {
            let bad = output::paint(Stream::Err, Color::Red, "failed");
            let errors = if found.len() == 1 { "error" } else { "errors" };
            // After the errors, wherever these go.
            complain!(
                "{bad}: {failed} of {count} hosts, {} {errors} in {time}",
                found.len()
            );
        }
    }
    Ok(failed == 0)
}

/// The hosts to check for, by the rules in [`HELP`].
fn find_hosts(command: Command, targets: &[Target]) -> Result<Hosts> {
    if !command.facts_files.is_empty() {
        let list = read_hosts(&command.facts_files)?;
        return Ok(Hosts {
            list,
            of: String::new(),
            all: false,
            strange: vec![],
        });
    }
    let named = command.server.server.is_some() || !command.hosts.is_empty();
    let of_project = targets.iter().find_map(|t| t.project.server.as_ref());
    if !named {
        let facts = engine::gather(&command.facts.dirs()?, None)?;
        let is_here =
            |target: &Target| own(target, &facts).is_some_and(|manifest| manifest.is_file());
        if of_project.is_none() || targets.iter().any(is_here) {
            let name = Some(facts.hostname()).filter(|name| !name.is_empty());
            let name = name.unwrap_or_else(|| "this machine".into());
            return Ok(Hosts {
                list: vec![Host { name, facts }],
                of: String::new(),
                all: false,
                strange: vec![],
            });
        }
    }
    let server = command.server.or(of_project)?;
    let sent = uplink::facts::ask(&server, &command.hosts)?;
    if !sent.silent.is_empty() {
        say!(
            "left out, as {} has no facts of them yet: {}",
            server.address(),
            some_of(&sent.silent)
        );
    }
    let (mut list, mut strange) = (vec![], vec![]);
    for (name, facts) in sent.hosts {
        match Gathered::sent(facts) {
            Ok(facts) => list.push(Host { name, facts }),
            Err(e) => strange.push((name, format!("its facts cannot be used: {e:#}"))),
        }
    }
    let of = format!(" of {}", server.address());
    Ok(Hosts {
        list,
        of,
        all: command.hosts.is_empty(),
        strange,
    })
}

/// The manifest that the agent of a host applies, if it can be one of this project.
fn own(target: &Target, facts: &Gathered) -> Option<PathBuf> {
    let base = &target.project.base;
    let manifest = base.join(facts.manifest()?);
    let manifest = manifest.canonicalize().unwrap_or(manifest);
    manifest.starts_with(base).then_some(manifest)
}

/// What to run for a host. For all hosts of a server, a manifest that was named is only for those that apply it.
fn wanted(target: &Target, host: &Host, all: bool) -> Option<PathBuf> {
    let applied = || own(target, &host.facts).or_else(|| target.project.entry.clone());
    match target.manifest() {
        Some(manifest) if all => {
            let own = own(target, &host.facts);
            Some(manifest.clone()).filter(|m| own.as_ref() == Some(m))
        }
        Some(manifest) => Some(manifest.clone()),
        None => applied(),
    }
}

/// What does not work on a host.
fn check(target: &Target, manifest: &Path, facts: &Gathered) -> Result<Vec<String>> {
    let project = &target.project;
    let name = project.relative(manifest);
    if !manifest.is_file() {
        return Ok(vec![format!(
            "its agent applies {name}, which is not in this project"
        )]);
    }
    let run = || engine::run_file(project, manifest, facts, options(false));
    let mut wrong: Vec<String> = limited(&name, run)?.error.into_iter().collect();
    if target.manifest().is_none() && !project.events.is_empty() {
        let run = || engine::run_events(project, facts, options(false));
        wrong.extend(limited("[events] in Caravel.toml", run)?.error);
    }
    Ok(wrong)
}

/// Do something for each of these, several at once, and return the results in the same order.
fn at_once<T: Sync, R: Send>(all: &[T], work: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(vec![]);
    let threads = thread::available_parallelism().map_or(1, NonZero::get);
    thread::scope(|scope| {
        for _ in 0..threads.min(all.len()) {
            scope.spawn(|| {
                while let Some((n, one)) =
                    Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|n| Some((n, all.get(n)?)))
                {
                    let result = work(one);
                    if let Ok(mut done) = done.lock() {
                        done.push((n, result));
                    }
                }
            });
        }
    });
    let mut done = (done.into_inner()).map_err(|_| anyhow::anyhow!("a check ended early"))?;
    done.sort_by_key(|(n, _)| *n);
    done.into_iter().map(|(_, result)| result).collect()
}

/// How to call what is checked.
fn shown(target: &Target) -> String {
    let base = &target.project.base;
    match (target.manifest(), base.file_name()) {
        (Some(manifest), _) => target.project.relative(manifest),
        (None, Some(name)) => name.to_string_lossy().into_owned(),
        (None, None) => base.display().to_string(),
    }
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

/// The facts in these files and folders, each of one host.
fn read_hosts(paths: &[PathBuf]) -> Result<Vec<Host>> {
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
        let name = name.unwrap_or_else(|| file.display().to_string());
        Ok(Host { name, facts })
    };
    files.into_iter().map(read).collect()
}
