//! Runs a manifest: exposes resources to Lua and records what happened.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use mlua::serde::SerializeOptions;
use mlua::{Lua, LuaSerdeExt, MultiValue, Value as LuaValue, VmState};
use nix::unistd::geteuid;
use serde_json::Value;

use self::data::add_data_functions;
use self::declare::{Parse, parse, register};
use self::lua_env::{
    add_secret_functions, facts_global, first_cause, is_certain, lua_error, masked_print,
    on_missing, refuse_missing_values, require_function,
};
use self::module::Bases;
use self::output::{announce, mask_report};
use self::reactions::{Reactions, flush};
use self::run::{Failure, Run, now};
use crate::command;
use crate::config;
use crate::history::History;
use crate::module::Module;
use crate::project::{CONFIG_FILE, EXTENSION, Project};
use crate::report::{Certain, Mode, Report, SCHEMA_VERSION, Status, Summary};
use crate::resource::purge::Purges;
use crate::resource::{Context, Kind, Resource, common::sha256_hex, each_resource};
use crate::secrets::Session;
use crate::template;
use caravel_devkit::file::user_name;

pub mod data;
mod declare;
mod facts;
pub use facts::{CaravelFacts, Gathered, OWN_FACTS, collect, fact_schemas, gather};
mod defaults;
mod handle;
mod lua_env;
mod module;
mod output;
pub use output::describe;
mod params;
mod reactions;
mod run;

/// Instructions for AI assistants, shipped in the binary so they match its version.
pub const SKILL: &str = include_str!("../../skills/caravel/SKILL.md");
/// The one for writing modules.
pub const MODULE_SKILL: &str = include_str!("../../skills/caravel-module/SKILL.md");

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

/// Run a manifest, or that of a directory, and report the outcome.
///
/// Problems with the manifest or its resources are recorded in the report; `Err` means
/// the run could not be started at all.
pub fn apply(path: &Path, options: Options) -> Result<Report> {
    let project = Project::open(path)?;
    let Some(entry) = &project.entry else {
        bail!(
            "there is no init.{EXTENSION} in {}; name a manifest, such as `caravel apply \
             hosts/web1.{EXTENSION}`",
            path.display()
        );
    };
    let mut report = run_checked(&project, &project.relative(entry), &read(entry)?, options)?;
    report.manifest = Some(entry.display().to_string());
    Ok(report)
}

/// Run code from the command line, in the project of the working directory if there is one.
pub fn apply_code(code: &str, options: Options) -> Result<Report> {
    run_checked(&Project::here()?, COMMAND_LINE, code, options)
}

fn run_checked(project: &Project, name: &str, code: &str, options: Options) -> Result<Report> {
    let facts = gather(&options.facts_dirs, None)?;
    // Before anything that may take a while, such as downloading modules.
    announce(name, &facts, !options.purpose.changes());
    if options.purpose.looks()
        && let Some(report) = precheck(project, name, code, &facts, &options)?
    {
        return Ok(report);
    }
    run_code(project, name, code, &facts, options)
}

fn read(file: &Path) -> Result<String> {
    fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))
}

/// Run the code without looking at the system, to find a mistake before the first change rather than
/// halfway. Properties of resources are not known then, so once the code has used one, only mistakes that
/// do not depend on it count. Returns the report if there is something wrong.
fn precheck(
    project: &Project,
    name: &str,
    code: &str,
    facts: &Gathered,
    options: &Options,
) -> Result<Option<Report>> {
    let trial = Options {
        purpose: Purpose::Precheck,
        state_dir: None,
        ..options.clone()
    };
    let mut report = run_code(project, name, code, facts, trial)?;
    if report.error.is_none() {
        return Ok(None);
    }
    if options.purpose.changes() {
        report.mode = Mode::Apply;
    }
    // Nothing was looked at.
    report.resources.retain(|r| r.status == Status::Failed);
    report.finish();
    Ok(Some(report))
}

/// Run a manifest of a project.
pub fn run_file(
    project: &Project,
    file: &Path,
    facts: &Gathered,
    options: Options,
) -> Result<Report> {
    let mut report = run_code(
        project,
        &project.relative(file),
        &read(file)?,
        facts,
        options,
    )?;
    report.manifest = Some(file.display().to_string());
    Ok(report)
}

/// Run code as if it were in the base of a project. Messages call it `name`.
pub fn run_code(
    project: &Project,
    name: &str,
    code: &str,
    facts: &Gathered,
    options: Options,
) -> Result<Report> {
    let Gathered { collected, saved } = facts;
    let modules = (project.modules.names())
        .map(|name| project.modules.open(name))
        .collect::<Result<Vec<_>>>()?;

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
        bases: Rc::new(Bases::new(project, &modules)),
        within: vec![],
        resources: vec![],
        declared: HashMap::new(),
        failure: None,
        reactions: Reactions::read(purpose, options.state_dir.as_deref())?,
        asked: Rc::default(),
        details: None,
        exclusive: vec![],
        purges: Purges::default(),
        unknown: Rc::default(),
        purpose,
        verbose: options.verbose,
    }));

    let outcome = execute(&run, name, modules, code, collected, saved.as_ref());

    let mut run = run.borrow_mut();
    let secrets = Rc::clone(&run.ctx.secrets);
    // A resource failure wins over whatever Lua did afterward, including pcall.
    let declaration = run.failure.is_some();
    let error = run.failure.take().or_else(|| {
        outcome.err().map(|e| Failure {
            message: first_cause(&e),
            certain: is_certain(&e),
        })
    });
    // Code that asks for `changed` may stop by itself because nothing is, but what it declares must be right.
    let known = !run.unknown.get() && (declaration || !run.asked.get());
    let error = error.filter(|e| purpose != Purpose::Precheck || known || e.certain);
    let error = error.map(|e| match purpose {
        Purpose::Check if run.unknown.get() && !declaration && !e.certain => format!(
            "{}; the code used a value that a check cannot know yet, which may be the only reason",
            e.message
        ),
        _ => e.message,
    });
    run.reactions.finish(error.is_none());
    history.finish(error.is_none());

    report.manifest = Some(name.to_string());
    report.manifest_sha256 = Some(sha256_hex(code.as_bytes()));
    report.finished_at = now();
    report.duration_ms = started.elapsed().as_millis() as u64;
    report.error = error;
    report.details = run.details.take();
    report.resources = std::mem::take(&mut run.resources);
    mask_report(&secrets, &mut report);
    report.finish();
    Ok(report)
}

/// Who logged in to run this. The kernel keeps that through `sudo` and `su`, where logins are set up for it.
pub fn run_by() -> String {
    let login = fs::read_to_string("/proc/self/loginuid").ok();
    let login = login.and_then(|id| id.trim().parse::<u32>().ok());
    // The highest number is that nobody logged in, as for a service.
    let login = login.filter(|id| *id != u32::MAX);
    let me = geteuid().as_raw();
    // Only `sudo` can have set this for root, or root.
    let sudo = std::env::var("SUDO_USER").ok().filter(|_| me == 0);
    match (login, sudo) {
        (Some(id), _) => user_name(id),
        (None, Some(name)) => name,
        (None, None) => user_name(me),
    }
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
        details: None,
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
    collected: &fact_rs::Collected,
    saved: Option<&Value>,
) -> mlua::Result<()> {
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
    globals.set("caravel", &caravel)?;
    globals.set("facts", facts_global(&lua, collected, saved)?)?;
    // Lets Ctrl-C stop a loop that never reaches a resource.
    lua.set_interrupt(|_| {
        if command::interrupted() {
            Err(mlua::Error::runtime("interrupted"))
        } else {
            Ok(VmState::Continue)
        }
    });

    globals.set("require", require_function(&lua, &run.borrow().bases)?)?;

    // Validation runs code without real values, so its output would mislead.
    if !purpose.looks() {
        globals.set("print", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    } else {
        globals.set(
            "print",
            masked_print(&lua, Rc::clone(&run.borrow().ctx.secrets))?,
        )?;
    }

    template::install_ordered_pairs(&lua)?;
    refuse_missing_values(&lua, &run.borrow().unknown)?;

    // Typos must fail loudly rather than evaluate to nil.
    on_missing(&lua, &globals, |key| {
        Err(mlua::Error::runtime(format!("undefined variable '{key}'")))
    })?;

    lua.set_named_registry_value(HANDLES, lua.create_table()?)?;

    for module in modules {
        let key = module.name.clone();
        let table = module::load(&lua, run, module).map_err(lua_error)?;
        caravel.raw_set(key, table)?;
    }
    on_missing(&lua, &caravel, |key| {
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
