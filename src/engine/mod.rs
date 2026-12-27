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
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use self::declare::{parse, register};
use self::lua_env::{
    add_secret_functions, facts_global, first_cause, lua_error, masked_print, on_missing,
    read_facts, require_function,
};
use self::module::Bases;
use self::output::mask_report;
use self::queue::flush;
use self::run::{Run, now};
use crate::command;
use crate::config;
use crate::module::Module;
use crate::project::{CONFIG_FILE, EXTENSION, Project};
use crate::report::{Mode, Report, SCHEMA_VERSION, Status, Summary};
use crate::resource::{Context, Kind, common::sha256_hex, each_resource};
use crate::secrets::Session;
use crate::state::Owed;
use crate::template;

mod declare;
mod handle;
mod lua_env;
mod module;
mod output;
mod params;
mod queue;
mod run;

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
    /// Private key for secrets, instead of the default places.
    pub key_file: Option<PathBuf>,
    /// Where to remember what a run that fails still has to do. `None` to forget it.
    pub state_dir: Option<PathBuf>,
}

/// Registry table of handles, so that actions can update them.
const HANDLES: &str = "caravel.handles";

/// Missing values become `nil`, not a truthy "null" placeholder.
fn to_lua(lua: &Lua, value: &impl serde::Serialize) -> mlua::Result<LuaValue> {
    let options = SerializeOptions::new()
        .serialize_none_to_null(false)
        .serialize_unit_to_null(false);
    lua.to_value_with(value, options)
}

/// The facts for one or more runs.
pub struct Gathered {
    collected: fact_rs::Collected,
    /// From a file, instead of this machine's.
    saved: Option<Value>,
}

/// The facts of this machine: those of fact-rs, custom ones, and Caravel's own.
pub fn collect(dirs: &[PathBuf]) -> Result<fact_rs::Collected> {
    let mut collected = fact_rs::collect_with_custom(dirs);
    let own = serde_json::to_value(CaravelFacts {
        version: env!("CARGO_PKG_VERSION").into(),
        manifest: config::read()?.manifest,
    })?;
    if collected
        .facts
        .custom
        .insert(OWN_FACTS.into(), own)
        .is_some()
    {
        complain!(
            "{} the custom fact {OWN_FACTS} is ignored, as Caravel sets it itself",
            crate::output::warning()
        );
    }
    Ok(collected)
}

/// The name of Caravel's own facts.
pub const OWN_FACTS: &str = "caravel";

/// Caravel's own settings on this machine.
#[derive(Serialize, JsonSchema)]
pub struct CaravelFacts {
    /// Version of Caravel.
    version: String,
    /// What the agent is set to apply, from `config.toml`. Null if it has nothing to apply.
    manifest: Option<PathBuf>,
}

/// Collect facts, or read those saved in `file`, and print any warnings about them.
pub fn gather(dirs: &[PathBuf], file: Option<&Path>) -> Result<Gathered> {
    let (collected, saved) = match file {
        Some(file) => read_facts(file).map(|(collected, saved)| (collected, Some(saved)))?,
        None => (collect(dirs)?, None),
    };
    for warning in &collected.warnings {
        complain!("{} fact {warning}", crate::output::warning());
    }
    Ok(Gathered { collected, saved })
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
    let facts = gather(&options.facts_dirs, None)?;
    run_file(&project, entry, &facts, options)
}

/// Run a manifest of a project.
pub fn run_file(
    project: &Project,
    file: &Path,
    facts: &Gathered,
    options: Options,
) -> Result<Report> {
    let code = fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let mut report = run_code(project, &project.relative(file), &code, facts, options)?;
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
    let mut report = empty_report(facts, options.check)?;

    let run = Rc::new(RefCell::new(Run {
        ctx: Context {
            check: options.check,
            diff: options.diff,
            base_dir: project.base.clone(),
            pending: false,
            secrets: Session::new(&project.base, options.key_file),
            secret: false,
        },
        bases: Rc::new(Bases::new(project, &modules)),
        within: vec![],
        resources: vec![],
        declared: HashMap::new(),
        failure: None,
        queue: vec![],
        owed: Owed::read(options.state_dir.as_deref())?,
        actions: HashMap::new(),
        exclusive: vec![],
        purged: vec![],
        chain: vec![],
        queued_at: None,
        validate_only: options.validate_only,
        verbose: options.verbose,
    }));

    let outcome = execute(&run, name, modules, code, collected, saved.as_ref());

    let mut run = run.borrow_mut();
    let secrets = Rc::clone(&run.ctx.secrets);
    // A resource failure wins over whatever Lua did afterwards, including pcall.
    let error = run
        .failure
        .take()
        .or_else(|| outcome.err().map(|e| first_cause(&e)));

    report.manifest = Some(name.to_string());
    report.manifest_sha256 = Some(sha256_hex(code.as_bytes()));
    report.finished_at = now();
    report.duration_ms = started.elapsed().as_millis() as u64;
    report.error = error;
    report.resources = std::mem::take(&mut run.resources);
    mask_report(&secrets, &mut report);
    report.finish();
    Ok(report)
}

/// The report of a run without any resources.
pub fn empty_report(facts: &Gathered, check: bool) -> Result<Report> {
    let Gathered { collected, .. } = facts;
    // By name, so that this builds with any version of fact-rs.
    let hostname = serde_json::to_value(&collected.facts)?["network"]["hostname"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let started_at = now();
    Ok(Report {
        schema_version: SCHEMA_VERSION,
        run_id: uuid::Uuid::new_v4().to_string(),
        caravel_version: env!("CARGO_PKG_VERSION"),
        hostname,
        manifest: None,
        manifest_sha256: None,
        mode: if check { Mode::Check } else { Mode::Apply },
        finished_at: started_at.clone(),
        started_at,
        duration_ms: 0,
        status: Status::Unchanged,
        error: None,
        summary: Summary::default(),
        resources: vec![],
        facts: collected.facts.clone(),
        fact_warnings: collected.warnings.clone(),
    })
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
