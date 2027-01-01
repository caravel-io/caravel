//! Runs a manifest: exposes resources to Lua and records what happened.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use mlua::serde::SerializeOptions;
use mlua::{Lua, LuaSerdeExt, MultiValue, Value as LuaValue, VmState};

use self::attempt::add_try;
use self::data::add_data_functions;
use self::declare::{Parse, parse, register};
use self::failure::{Before, Failure};
use self::lua_env::{
    add_secret_functions, facts_global, lua_error, masked_print, notice_giving_up, on_missing,
    refuse_missing_values, require_function,
};
use self::module::Bases;
use self::output::{announce, mask_report};
use self::reactions::{Reactions, flush};
use self::run::{Run, now};
use crate::command;
use crate::config;
use crate::history::History;
use crate::module::Module;
use crate::project::{CONFIG_FILE, EXTENSION, Events, Project};
use crate::report::{
    Certain, Mode, Report, ResourceReport, SCHEMA_VERSION, Status, Summary, run_by,
};
use crate::resource::purge::Purges;
use crate::resource::{Context, Kind, Resource, common::sha256_hex, each_resource};
use crate::secrets::Session;
use crate::template;

pub mod attempt;
pub mod data;
mod declare;
mod facts;
pub use facts::{CaravelFacts, Gathered, OWN_FACTS, collect, fact_schemas, gather};
mod defaults;
mod events;
mod failure;
mod get;
mod handle;
mod lua_env;
mod module;
mod output;
pub(crate) use handle::is_handle;
pub use output::describe;
pub(crate) use sealed::is_from_data;
mod params;
mod reactions;
mod run;
mod sealed;

/// Instructions for AI assistants, shipped in the binary so they match its version.
pub const SKILL: &str = include_str!("../../skills/caravel/SKILL.md");
/// The one for running Caravel on a host.
pub const AGENT_SKILL: &str = include_str!("../../skills/caravel-agent/SKILL.md");
/// The one for writing modules.
pub const MODULE_SKILL: &str = include_str!("../../skills/caravel-module/SKILL.md");
/// The one for running the server.
pub const SERVER_SKILL: &str = include_str!("../../skills/caravel-server/SKILL.md");

/// What messages and the report call code that was given with `caravel apply -e`, as in `-e:1`.
pub const COMMAND_LINE: &str = "-e";

/// What a run is for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Purpose {
    /// To make this machine as declared.
    #[default]
    Apply,
    /// To find what differs on this machine, for `--check`.
    Check,
    /// To find what is certainly wrong, just before one of these two. Nothing is looked at, but the facts and
    /// the secrets are those of this machine.
    Precheck,
    /// To find mistakes, for `caravel validate`. Nothing is looked at, secrets are not read, and the code may
    /// come from anyone.
    Validate,
    /// The same for an example, so the files that it takes from a project need not be there.
    Example,
}

impl Purpose {
    /// Of a run on this machine: only to look, or to change it.
    pub fn of(check: bool) -> Self {
        match check {
            true => Self::Check,
            false => Self::Apply,
        }
    }

    /// Whether it may change this machine, and so has something to remember for the next run.
    pub fn changes(self) -> bool {
        self == Self::Apply
    }

    /// Whether it looks at this machine. If not, the properties of resources are not known.
    pub fn looks(self) -> bool {
        matches!(self, Self::Apply | Self::Check)
    }

    /// Whether secrets are read.
    pub fn reads_secrets(self) -> bool {
        !matches!(self, Self::Validate | Self::Example)
    }
}

#[derive(Clone, Default)]
pub struct Options {
    pub purpose: Purpose,
    /// With [`Purpose::Validate`], only fail for what is wrong on every host.
    pub loose: bool,
    pub diff: bool,
    /// Also show resources that are as declared, and where each is declared.
    pub verbose: bool,
    /// Directories of custom facts, later ones winning. Empty for none.
    pub facts_dirs: Vec<PathBuf>,
    /// Private key for secrets, instead of the default places.
    pub key_file: Option<PathBuf>,
    /// Where to remember what a run that fails still has to do. `None` to forget it.
    pub state_dir: Option<PathBuf>,
}

/// The most memory for the code of a manifest that is only validated.
const MOST_MEMORY: usize = 512 * 1024 * 1024;

/// Registry table of handles, so that actions can update them.
const HANDLES: &str = "caravel.handles";

/// Missing values become `nil`, not a truthy "null" placeholder.
fn to_lua(lua: &Lua, value: &impl serde::Serialize) -> mlua::Result<LuaValue> {
    let options = SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

/// What [`carry_out`] runs.
struct Job<'a> {
    /// Of the manifest, as messages call it.
    name: &'a str,
    /// `None` if there is nothing to run but the events.
    code: Option<&'a str>,
    /// If it has failed already, without a change: why, and what the report has about it. The code does not run then.
    failed: Option<(Failure, Vec<ResourceReport>)>,
    events: &'a Events,
}

/// Run a manifest, or that of a directory, and report the outcome.
///
/// Problems with the manifest or its resources are recorded in the report; `Err` means
/// the run could not be started at all.
pub fn apply(path: &Path, options: Options) -> Result<Report> {
    let find = || {
        let project = Project::open(path)?;
        let Some(entry) = project.entry.clone() else {
            bail!(
                "there is no init.{EXTENSION} in {}; name a manifest, such as `caravel apply \
                 manifests/role/web.{EXTENSION}`",
                path.display()
            );
        };
        let code = read(&entry)?;
        Ok((project, entry, code))
    };
    let (project, entry, code) = match find() {
        Ok(found) => found,
        Err(e) => return not_there(path, e, options),
    };
    let name = project.relative(&entry);
    let mut report = run_checked(&project, &name, &code, &project.events, options)?;
    report.manifest = Some(entry.display().to_string());
    Ok(report)
}

/// The manifest at `path` cannot be run because of `error`. If its project has events, they are run, and there is a
/// report. Otherwise this is the error.
pub fn not_there(path: &Path, error: anyhow::Error, options: Options) -> Result<Report> {
    // If the project itself cannot be read, that is what `error` says.
    let project = Project::around(path).ok().flatten();
    let Some(project) = project.filter(|project| !project.events.is_empty()) else {
        return Err(error);
    };
    let facts = gather(&options.facts_dirs, None)?;
    let name = path.display().to_string();
    announce(&name, &facts, !options.purpose.changes());
    let job = Job {
        name: &name,
        code: None,
        failed: Some((Failure::at_start(&error), vec![])),
        events: &project.events,
    };
    Ok(carry_out(&project, job, &facts, options)?.0)
}

/// Run code from the command line, in the project of the working directory if there is one.
pub fn apply_code(code: &str, options: Options) -> Result<Report> {
    let none = Events::default();
    run_checked(&Project::here()?, COMMAND_LINE, code, &none, options)
}

fn run_checked(
    project: &Project,
    name: &str,
    code: &str,
    events: &Events,
    options: Options,
) -> Result<Report> {
    let facts = gather(&options.facts_dirs, None)?;
    // Before anything that may take a while, such as downloading modules.
    announce(name, &facts, !options.purpose.changes());
    let mut job = Job {
        name,
        code: Some(code),
        failed: None,
        events,
    };
    if options.purpose.looks()
        && let Some((report, failure)) = precheck(project, &job, &facts, &options)?
    {
        if events.is_empty() || command::interrupted() {
            return Ok(report);
        }
        job.failed = Some((failure, report.resources));
    }
    Ok(carry_out(project, job, &facts, options)?.0)
}

fn read(file: &Path) -> Result<String> {
    fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))
}

/// Run the code without looking at the system, to find a mistake before the first change rather than
/// halfway. Properties of resources are not known then, so once the code has used one, only mistakes that
/// do not depend on it count. Returns the report if there is something wrong, and what.
fn precheck(
    project: &Project,
    job: &Job,
    facts: &Gathered,
    options: &Options,
) -> Result<Option<(Report, Failure)>> {
    let trial = Options {
        purpose: Purpose::Precheck,
        state_dir: None,
        ..options.clone()
    };
    let job = Job {
        failed: None,
        ..*job
    };
    let (mut report, failure) = carry_out(project, job, facts, trial)?;
    let Some(failure) = failure else {
        return Ok(None);
    };
    if options.purpose.changes() {
        report.mode = Mode::Apply;
    }
    // Nothing was looked at.
    report.resources.retain(|r| r.status == Status::Failed);
    report.finish();
    Ok(Some((report, failure)))
}

/// Run a manifest of a project, without the events.
pub fn run_file(
    project: &Project,
    file: &Path,
    facts: &Gathered,
    options: Options,
) -> Result<Report> {
    let name = project.relative(file);
    let mut report = run_code(project, &name, &read(file)?, facts, options)?;
    report.manifest = Some(file.display().to_string());
    Ok(report)
}

/// Run the events of a project alone, which is only of use to find mistakes in them.
pub fn run_events(project: &Project, facts: &Gathered, options: Options) -> Result<Report> {
    let job = Job {
        name: CONFIG_FILE,
        code: None,
        failed: None,
        events: &project.events,
    };
    Ok(carry_out(project, job, facts, options)?.0)
}

/// Run code as if it were in the base of a project. Messages call it `name`.
pub fn run_code(
    project: &Project,
    name: &str,
    code: &str,
    facts: &Gathered,
    options: Options,
) -> Result<Report> {
    let job = Job {
        name,
        code: Some(code),
        failed: None,
        events: &Events::default(),
    };
    Ok(carry_out(project, job, facts, options)?.0)
}

/// Returns the report, and why the run failed, with secrets masked in both.
fn carry_out(
    project: &Project,
    job: Job,
    facts: &Gathered,
    options: Options,
) -> Result<(Report, Option<Failure>)> {
    let Job {
        name,
        code,
        failed,
        events,
    } = job;
    let modules = || -> Result<Vec<Module>> {
        let names = project.modules.names();
        names.map(|name| project.modules.open(name)).collect()
    };
    let opened = modules()?;

    command::set_most_output(config::read()?.max_output());
    let started = Instant::now();
    let purpose = options.purpose;
    let mut report = empty_report(facts, !purpose.changes())?;

    let secrets = Session::new(&project.base, options.key_file);
    let history = match &options.state_dir {
        Some(dir) if purpose.changes() => {
            let id = (report.run_id.clone(), project.base.join(name));
            let limits = config::read()?.history();
            History::open(dir, limits, Some(id))
        }
        _ => History::off(),
    };
    let run = Rc::new(RefCell::new(Run {
        ctx: Context {
            shared: caravel_devkit::Context {
                check: !purpose.changes(),
                diff: options.diff,
                ..Default::default()
            },
            base_dir: project.base.clone(),
            secrets,
            history: Rc::clone(&history),
            files: Rc::default(),
        },
        bases: Rc::new(Bases::new(project, &opened)),
        within: vec![],
        resources: vec![],
        declared: HashMap::new(),
        failure: None,
        stopped: Rc::default(),
        handled: false,
        gave_up: Rc::default(),
        reactions: Reactions::read(purpose, options.state_dir.as_deref())?,
        pending: Rc::default(),
        asked: Rc::default(),
        details: None,
        exclusive: vec![],
        purges: Purges::default(),
        unknown: Rc::default(),
        missing: Rc::default(),
        purpose,
        loose: options.loose,
        verbose: options.verbose,
    }));

    let first = if let Some((failure, resources)) = failed {
        run.borrow_mut().resources = resources;
        Some(failure)
    } else if let Some(code) = code {
        let outcome = execute(&run, name, opened, code, facts, &Before::Nothing);
        let mut run = run.borrow_mut();
        // A resource failure wins over whatever Lua did afterward, including pcall.
        let failure = run.take_failure();
        let failure = failure.or_else(|| outcome.err().map(|e| Failure::in_code(&run, &e)));
        failure.filter(|f| run.counts(f))
    } else {
        None
    };
    let failure = events::follow(&run, events, first, &|file, before| {
        let code = read(file).map_err(lua_error)?;
        let modules = modules().map_err(lua_error)?;
        execute(&run, &project.relative(file), modules, &code, facts, before)
    });

    let mut run = run.borrow_mut();
    let secrets = Rc::clone(&run.ctx.secrets);
    let failure = failure.map(|f| f.masked(&secrets));
    let complete = failure.is_none() && !run.handled;
    run.reactions.finish(complete);
    history.finish(complete);

    report.manifest = Some(name.to_string());
    report.manifest_sha256 = code.map(|code| sha256_hex(code.as_bytes()));
    report.finished_at = now();
    report.duration_ms = started.elapsed().as_millis() as u64;
    report.details = run.details.take();
    report.loaded = run.bases.loaded.take();
    report.resources = std::mem::take(&mut run.resources);
    mask_report(&secrets, &mut report);
    // Masked above, and once is enough.
    report.error = failure.as_ref().map(|f| f.message.clone());
    let shown = failure.as_ref().is_some_and(|f| f.shown);
    report.shown = report.error.clone().filter(|_| shown);
    report.finish();
    Ok((report, failure))
}

/// The report of a run without any resources.
pub fn empty_report(facts: &Gathered, check: bool) -> Result<Report> {
    let Gathered { collected, .. } = facts;
    let started_at = now();
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        run_id: uuid::Uuid::new_v4().to_string(),
        caravel_version: env!("CARGO_PKG_VERSION"),
        hostname: facts.hostname(),
        run_by: run_by(),
        manifest: None,
        manifest_sha256: None,
        commit: None,
        mode: if check { Mode::Check } else { Mode::Apply },
        finished_at: started_at.clone(),
        started_at,
        duration_ms: 0,
        status: Status::Unchanged,
        error: None,
        shown: None,
        details: None,
        loaded: BTreeSet::new(),
        summary: Summary::default(),
        resources: vec![],
        facts: collected.facts.clone(),
        fact_warnings: collected.warnings.clone(),
    })
}

/// The report of a run that could not begin.
pub fn failed_report(facts: &Gathered, check: bool, error: &anyhow::Error) -> Result<Report> {
    let mut report = empty_report(facts, check)?;
    report.error = Some(format!("{error:#}"));
    report.finish();
    Ok(report)
}

fn resource_names() -> Vec<&'static str> {
    macro_rules! names {
        ($($resource:ty),*) => { vec![$(<$resource as Resource>::TYPE),*] };
    }
    each_resource!(names)
}

/// The one of `known` that `name` is most likely a misspelling of, as `; did you mean 'File'?`.
fn similar(name: &str, known: &[&str]) -> String {
    let name = name.to_lowercase();
    let best = known
        .iter()
        .map(|k| (strsim::damerau_levenshtein(&name, &k.to_lowercase()), k));
    match best.min() {
        Some((distance, known)) if distance <= known.len() / 3 => {
            format!("; did you mean '{known}'?")
        }
        _ => String::new(),
    }
}

fn execute(
    run: &Rc<RefCell<Run>>,
    name: &str,
    modules: Vec<Module>,
    code: &str,
    facts: &Gathered,
    before: &Before,
) -> mlua::Result<()> {
    let Gathered { collected, saved } = facts;
    let lua = Lua::new();
    // A run may use what it needs. The code that is only looked at may come from anyone.
    let purpose = run.borrow().purpose;
    if !purpose.reads_secrets() {
        lua.set_memory_limit(MOST_MEMORY)?;
    }
    let globals = lua.globals();

    let core = lua.create_table()?;
    macro_rules! register_all {
        ($($resource:ty),*) => { $({
            let kind = Kind::of::<$resource>();
            let known = kind.clone();
            let parse: Parse = Box::new(move |_, _, params| parse::<$resource>(&known, params));
            register(&lua, &core, run, kind, parse)?;
        })* };
    }
    each_resource!(register_all);
    on_missing(&lua, &core, |key| {
        let known = resource_names();
        let message = format!("caravel.core has no '{key}'{}", similar(key, &known));
        Err(lua_error(Certain::about(key, message)))
    })?;
    let caravel = lua.create_table()?;
    caravel.set("core", core)?;
    add_secret_functions(&lua, &caravel, run)?;
    add_data_functions(&lua, &caravel, run)?;
    add_try(&lua, &caravel, run)?;
    caravel.set("failure", before.to_lua(&lua, &run.borrow())?)?;
    globals.set("caravel", &caravel)?;
    globals.set("facts", facts_global(&lua, collected, saved.as_ref())?)?;
    // Lets Ctrl-C stop a loop that never reaches a resource, and a failure stop code that goes on with `pcall`.
    let stopped = Rc::clone(&run.borrow().stopped);
    lua.set_interrupt(move |_| {
        if command::interrupted() {
            Err(mlua::Error::runtime("interrupted"))
        } else if stopped.get() {
            Err(mlua::Error::runtime("an earlier resource failed"))
        } else {
            Ok(VmState::Continue)
        }
    });

    globals.set("require", require_function(&lua, &run.borrow())?)?;

    // Validation runs code without real values, so its output would mislead.
    if !purpose.looks() {
        globals.set(
            "print",
            lua.create_function(|_, given: MultiValue| {
                given
                    .iter()
                    .try_for_each(|value| sealed::refuse_one(value, "this"))
            })?,
        )?;
    } else {
        globals.set(
            "print",
            masked_print(&lua, Rc::clone(&run.borrow().ctx.secrets))?,
        )?;
    }

    template::install_ordered_pairs(&lua)?;
    refuse_missing_values(&lua, &run.borrow().unknown)?;
    notice_giving_up(&lua, &run.borrow().gave_up)?;

    // Typos must fail loudly rather than evaluate to nil.
    let loose = run.borrow().loose;
    on_missing(&lua, &globals, move |key| {
        let message = format!("undefined variable '{key}'");
        Err(lua_error(Certain::or_not(loose, message)))
    })?;

    lua.set_named_registry_value(HANDLES, lua.create_table()?)?;

    for module in modules {
        let key = module.name.clone();
        let table = module::load(&lua, run, module).map_err(lua_error)?;
        caravel.raw_set(key, table)?;
    }
    on_missing(&lua, &caravel, |key| {
        // Also in a manifest that is no event, so that what both require can look at it: nothing failed before that.
        if key == "failure" {
            return Ok(());
        }
        Err(mlua::Error::runtime(format!(
            "there is no module '{key}'; is it listed in [dependencies] in {CONFIG_FILE}?"
        )))
    })?;

    let outcome = lua.load(code).set_name(format!("@{name}")).exec();
    // Which callbacks will run is not known before.
    if purpose == Purpose::Precheck && outcome.is_ok() {
        run.borrow().unknown.set(true);
    }
    let flushed = flush(run, outcome.is_ok());
    outcome.and(flushed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::{file::File, package::Package};

    #[test]
    fn resources_with_sensitive_are_recognized() {
        assert!(Kind::of::<File>().sensitive);
        assert!(!Kind::of::<Package>().sensitive);
        assert!(Kind::of::<File>().properties.contains(&"sha256".into()));
    }
}
