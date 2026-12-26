//! Runs a manifest: exposes resources to Lua and records what happened.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use mlua::serde::SerializeOptions;
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value as LuaValue, VmState};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use self::declare::{parse, register};
use self::lua_env::{
    add_secret_functions, facts_global, masked_print, read_facts, require_function,
};
use self::module::Bases;
use self::output::mask_report;
use self::queue::flush;
use crate::command;
use crate::module::Module;
use crate::project::{CONFIG_FILE, Project};
use crate::report::{Mode, Report, ResourceReport, SCHEMA_VERSION, Status, Summary};
use crate::resource::{Context, Kind, common::sha256_hex, each_resource};
use crate::secrets::Session;
use crate::template;

mod declare;
mod handle;
mod lua_env;
mod module;
mod output;
mod params;
mod queue;

/// Instructions for AI assistants, shipped in the binary so they match its version.
pub const SKILL: &str = include_str!("../../skills/caravel/SKILL.md");

/// Where administrators put custom facts.
pub const FACTS_DIR: &str = "/etc/caravel/facts.d";

#[derive(Clone, Default)]
pub struct Options {
    pub check: bool,
    pub diff: bool,
    /// Also show resources that are as declared, and where each is declared.
    pub verbose: bool,
    /// Only parse and validate each declaration, without looking at the system. Used
    /// to test documentation examples.
    pub validate_only: bool,
    /// Directories of custom facts, later ones winning. Empty for none.
    pub facts_dirs: Vec<PathBuf>,
    /// Facts saved with `caravel facts --output json`, to use instead of this machine's.
    pub facts_file: Option<PathBuf>,
    /// Private key for secrets, instead of the default places.
    pub key_file: Option<PathBuf>,
}

/// Where in the code something was declared, shown as `file:line`.
#[derive(Clone, Debug)]
struct At {
    file: String,
    line: usize,
    /// If that is in a module, the declaration that led there.
    within: Option<String>,
}

impl Run {
    /// Have `callbacks` run at the end.
    fn enqueue(&mut self, callbacks: impl IntoIterator<Item = Function>, at: &Option<At>) {
        for callback in callbacks {
            self.queue.push(Queued {
                callback,
                at: at.clone(),
                chain: self.chain.clone(),
                within: self.within.clone(),
            });
        }
    }

    /// `at`, to be shown when something else is being declared.
    fn place(&self, at: &Option<At>) -> Option<At> {
        let within = self.within.first();
        at.clone().map(|at| At {
            within: within.map(|w| format!("{}{}", w.label, at_suffix(&w.at))),
            ..at
        })
    }

    fn record(&self, kind: &str, name: String, at: &Option<At>) -> ResourceReport {
        ResourceReport {
            kind: kind.to_string(),
            name,
            file: at.as_ref().map(|a| a.file.clone()),
            line: at.as_ref().map(|a| a.line),
            within: self.within.iter().map(|w| w.label.clone()).collect(),
            status: Status::Unchanged,
            changes: vec![],
            error: None,
            started_at: now(),
            duration_ms: 0,
        }
    }
}

impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)?;
        match &self.within {
            Some(within) => write!(f, ", in {within}"),
            None => Ok(()),
        }
    }
}

/// The Lua line that called the current Rust function.
fn caller(lua: &Lua) -> Option<At> {
    lua.inspect_stack(1, |d| {
        let source = d.source().source?;
        Some(At {
            file: source.strip_prefix('@')?.to_string(),
            line: d.current_line()?,
            within: None,
        })
    })
    .flatten()
}

/// " at file:line", or nothing.
fn at_suffix(at: &Option<At>) -> String {
    at.as_ref().map(|a| format!(" at {a}")).unwrap_or_default()
}

/// An `on_change` callback waiting for the end of the run.
#[derive(Clone)]
struct Queued {
    callback: Function,
    /// Where the resource that queued it was declared.
    at: Option<At>,
    /// The callbacks that led to this one, if it was queued by one, as function pointers.
    chain: Vec<usize>,
    /// [`Run::within`] when it was queued.
    within: Vec<Within>,
}

/// A declaration of a module's resource.
#[derive(Clone)]
struct Within {
    /// Its type and name.
    label: String,
    at: Option<At>,
}

/// A method on a handle.
#[derive(Clone, PartialEq)]
struct Method {
    kind: String,
    resource: String,
    action: String,
}

struct Run {
    ctx: Context,
    bases: Rc<Bases>,
    /// The resources of modules that are being declared, each by the one before it.
    within: Vec<Within>,
    resources: Vec<ResourceReport>,
    /// Resources declared so far, with where each was declared.
    declared: HashMap<(String, String), Option<At>>,
    /// Starts of keys that belong to one declaration, by resource type.
    exclusive: Vec<(String, String, Option<At>)>,
    /// Directories being purged, the folder of what may stay in each, and where declared.
    purged: Vec<(PathBuf, PathBuf, Option<At>)>,
    /// The first resource failure. Once set, no further resource runs.
    failure: Option<String>,
    queue: Vec<Queued>,
    /// Which functions are methods on handles, by function pointer.
    actions: HashMap<usize, Method>,
    /// The callback being run from the queue, after those that led to it.
    chain: Vec<usize>,
    /// Position to record for an action called from the queue rather than from Lua.
    queued_at: Option<At>,
    validate_only: bool,
    /// See [`Options`].
    verbose: bool,
}

/// A declaration can run Lua code of its own: functions called by its template.
const NESTED: &str = "a resource cannot be declared, restarted or reloaded while another is \
                      being declared, such as from a template, or as a module loads";

/// Registry table of handles, so that actions can update them.
const HANDLES: &str = "caravel.handles";

fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}

/// Missing values become `nil`, not a truthy "null" placeholder.
fn to_lua(lua: &Lua, value: &impl serde::Serialize) -> mlua::Result<LuaValue> {
    let options = SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

/// Run a manifest or a Caravel directory and report the outcome.
///
/// Problems with the manifest or its resources are recorded in the report; `Err` means
/// the run could not be started at all.
pub fn apply(path: &Path, options: Options) -> Result<Report> {
    let project = Rc::new(Project::open(path)?);
    let code = fs::read_to_string(&project.entry)
        .with_context(|| format!("reading {}", project.entry.display()))?;

    let modules = (project.modules.iter())
        .map(|(name, dir)| {
            Module::open(name, dir).with_context(|| format!("module {name} in {CONFIG_FILE}"))
        })
        .collect::<Result<Vec<_>>>()?;

    let started = Instant::now();
    let started_at = now();
    let (collected, saved) = match &options.facts_file {
        Some(file) => read_facts(file).map(|(collected, saved)| (collected, Some(saved)))?,
        None => (fact_rs::collect_with_custom(&options.facts_dirs), None),
    };
    for warning in &collected.warnings {
        complain!("{} fact {warning}", crate::output::warning());
    }
    // By name, so that this builds with any version of fact-rs.
    let hostname = serde_json::to_value(&collected.facts)?["network"]["hostname"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    let run = Rc::new(RefCell::new(Run {
        ctx: Context {
            check: options.check,
            diff: options.diff,
            base_dir: project.base.clone(),
            pending: false,
            secrets: Session::new(&project.base, &project.secrets, options.key_file),
            secret: false,
        },
        bases: Rc::new(Bases::new(&project, &modules)),
        within: vec![],
        resources: vec![],
        declared: HashMap::new(),
        failure: None,
        queue: vec![],
        actions: HashMap::new(),
        exclusive: vec![],
        purged: vec![],
        chain: vec![],
        queued_at: None,
        validate_only: options.validate_only,
        verbose: options.verbose,
    }));

    let outcome = execute(&run, &project, modules, &code, &collected, saved);

    let mut run = run.borrow_mut();
    let secrets = Rc::clone(&run.ctx.secrets);
    // A resource failure wins over whatever Lua did afterwards, including pcall.
    let error = run
        .failure
        .take()
        .or_else(|| outcome.err().map(|e| e.to_string()));

    let mut report = Report {
        schema_version: SCHEMA_VERSION,
        run_id: uuid::Uuid::new_v4().to_string(),
        caravel_version: env!("CARGO_PKG_VERSION"),
        hostname,
        manifest: project.entry.display().to_string(),
        manifest_sha256: Some(sha256_hex(code.as_bytes())),
        mode: if options.check {
            Mode::Check
        } else {
            Mode::Apply
        },
        started_at,
        finished_at: now(),
        duration_ms: started.elapsed().as_millis() as u64,
        status: Status::Unchanged,
        error,
        summary: Summary::default(),
        resources: std::mem::take(&mut run.resources),
        facts: collected.facts,
        fact_warnings: collected.warnings,
    };
    mask_report(&secrets, &mut report);
    report.finish();
    Ok(report)
}

fn execute(
    run: &Rc<RefCell<Run>>,
    project: &Rc<Project>,
    modules: Vec<Module>,
    code: &str,
    collected: &fact_rs::Collected,
    saved: Option<Value>,
) -> mlua::Result<()> {
    let lua = Lua::new();
    let globals = lua.globals();

    let core = lua.create_table()?;
    macro_rules! register_all {
        ($($resource:ty),*) => { $(register(&lua, &core, run, Kind::of::<$resource>(), parse::<$resource>)?;)* };
    }
    each_resource!(register_all);
    let caravel = lua.create_table()?;
    caravel.set("core", core)?;
    add_secret_functions(&lua, &caravel, run)?;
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
    if run.borrow().validate_only {
        globals.set("print", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    } else {
        globals.set(
            "print",
            masked_print(&lua, Rc::clone(&run.borrow().ctx.secrets))?,
        )?;
    }

    template::install_ordered_pairs(&lua)?;

    // Typos must fail loudly rather than evaluate to nil.
    let strict = lua.create_table()?;
    strict.set(
        "__index",
        lua.create_function(|_, (_, key): (Table, String)| -> mlua::Result<()> {
            Err(mlua::Error::runtime(format!("undefined variable '{key}'")))
        })?,
    )?;
    globals.set_metatable(Some(strict))?;

    lua.set_named_registry_value(HANDLES, lua.create_table()?)?;

    for module in modules {
        let name = module.name.clone();
        let table = module::load(&lua, run, project, module)
            .map_err(|e| mlua::Error::runtime(format!("{e:#}")))?;
        caravel.raw_set(name, table)?;
    }
    let missing = lua.create_table()?;
    missing.set(
        "__index",
        lua.create_function(|_, (_, key): (Table, String)| -> mlua::Result<()> {
            Err(mlua::Error::runtime(format!(
                "there is no module '{key}'; is it listed in [modules] in {CONFIG_FILE}?"
            )))
        })?,
    )?;
    caravel.set_metatable(Some(missing))?;

    let outcome = lua
        .load(code)
        .set_name(format!("@{}", project.relative(&project.entry)))
        .exec();
    let flushed = flush(run, outcome.is_ok());
    outcome.and(flushed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::{file::File, package::Package};

    #[test]
    fn resources_with_sensitive_are_recognised() {
        assert!(Kind::of::<File>().sensitive);
        assert!(!Kind::of::<Package>().sensitive);
        assert!(Kind::of::<File>().properties.contains(&"sha256".into()));
    }
}
