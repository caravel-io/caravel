//! Runs a manifest: exposes resources to Lua and records what happened.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow, bail};
use mlua::serde::SerializeOptions;
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue, VmState};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::command;
use crate::report::{Mode, Report, ResourceReport, SCHEMA_VERSION, Status, Summary};
use crate::resource::{
    Context, Resource, State, exec::Exec, file::File, file::sha256_hex, package::Package,
    service::Service,
};

/// Instructions for AI assistants, shipped in the binary so they match its version.
pub const SKILL: &str = include_str!("../skills/caravel/SKILL.md");

/// Manifest file extension.
pub const EXTENSION: &str = "cvl";

#[derive(Clone, Copy, Default)]
pub struct Options {
    pub check: bool,
    pub diff: bool,
}

struct Run {
    ctx: Context,
    resources: Vec<ResourceReport>,
    /// Resources declared so far, with the line that declared them.
    declared: HashMap<(&'static str, String), Option<usize>>,
    /// The first resource failure. Once set, no further resource runs.
    failure: Option<String>,
}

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

/// Facts as Lua tables where a misspelled key is an error. A fact that is known but
/// unset reads as `nil`; tables keyed by device or mount point accept any key.
fn facts_table(lua: &Lua, path: &str, facts: &Map<String, Value>) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (key, value) in facts {
        match value {
            Value::Object(child) if !matches!(key.as_str(), "interfaces" | "mounts") => {
                table.raw_set(
                    key.as_str(),
                    facts_table(lua, &format!("{path}.{key}"), child)?,
                )?;
            }
            _ => table.raw_set(key.as_str(), to_lua(lua, value)?)?,
        }
    }
    strict(lua, &table, path, facts.keys().cloned().collect())?;
    Ok(table)
}

/// Make reading a key outside `known` an error.
fn strict(lua: &Lua, table: &Table, what: &str, known: Vec<String>) -> mlua::Result<()> {
    let what = what.to_string();
    let meta = lua.create_table()?;
    meta.set(
        "__index",
        lua.create_function(move |_, (_, key): (Table, String)| {
            if known.contains(&key) {
                Ok(LuaValue::Nil)
            } else {
                Err(mlua::Error::runtime(format!("{what} has no '{key}'")))
            }
        })?,
    )?;
    table.set_metatable(Some(meta))
}

/// Run one manifest and report the outcome.
///
/// Problems with the manifest or its resources are recorded in the report; `Err` means
/// the run could not be started at all.
pub fn apply(manifest: &Path, options: Options) -> Result<Report> {
    if manifest.is_dir() {
        bail!("directories of Caravel code are not supported yet; pass a .{EXTENSION} file");
    }
    if manifest.extension().is_none_or(|e| e != EXTENSION) {
        bail!("manifests must end in .{EXTENSION}: {}", manifest.display());
    }
    let manifest = manifest
        .canonicalize()
        .with_context(|| format!("finding manifest {}", manifest.display()))?;
    let code =
        fs::read_to_string(&manifest).with_context(|| format!("reading {}", manifest.display()))?;

    let started = Instant::now();
    let started_at = now();
    let facts: Map<String, Value> = fact_rs::build().context("gathering facts")?;
    let hostname = fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_string())
        .unwrap_or_default();

    let run = Rc::new(RefCell::new(Run {
        ctx: Context {
            check: options.check,
            diff: options.diff,
            manifest_dir: manifest.parent().unwrap_or(Path::new("/")).to_path_buf(),
            pending: false,
        },
        resources: vec![],
        declared: HashMap::new(),
        failure: None,
    }));

    let outcome = execute(&run, &manifest, &code, &facts);

    let mut run = run.borrow_mut();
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
        manifest: manifest.display().to_string(),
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
        facts,
    };
    report.finish();
    Ok(report)
}

fn execute(
    run: &Rc<RefCell<Run>>,
    manifest: &Path,
    code: &str,
    facts: &Map<String, Value>,
) -> mlua::Result<()> {
    let lua = Lua::new();
    let globals = lua.globals();

    let core = lua.create_table()?;
    register::<File>(&lua, &core, run)?;
    register::<Exec>(&lua, &core, run)?;
    register::<Package>(&lua, &core, run)?;
    register::<Service>(&lua, &core, run)?;
    let caravel = lua.create_table()?;
    caravel.set("core", core)?;
    globals.set("caravel", caravel)?;
    globals.set("facts", facts_table(&lua, "facts", facts)?)?;
    // Lets Ctrl-C stop a loop that never reaches a resource.
    lua.set_interrupt(|_| {
        if command::interrupted() {
            Err(mlua::Error::runtime("interrupted"))
        } else {
            Ok(VmState::Continue)
        }
    });

    globals.set(
        "require",
        lua.create_function(|_, _: String| -> mlua::Result<()> {
            Err(mlua::Error::runtime("require is not supported yet"))
        })?,
    )?;

    // Typos must fail loudly rather than evaluate to nil.
    let strict = lua.create_table()?;
    strict.set(
        "__index",
        lua.create_function(|_, (_, key): (Table, String)| -> mlua::Result<()> {
            Err(mlua::Error::runtime(format!("undefined variable '{key}'")))
        })?,
    )?;
    globals.set_metatable(Some(strict))?;

    lua.load(code)
        .set_name(format!("@{}", manifest.display()))
        .exec()
}

fn register<R: Resource + 'static>(
    lua: &Lua,
    core: &Table,
    run: &Rc<RefCell<Run>>,
) -> mlua::Result<()> {
    let run = Rc::clone(run);
    let function = lua.create_function(move |lua, params: LuaValue| {
        let line = lua.inspect_stack(1, |d| d.current_line()).flatten();
        let mut run = run.borrow_mut();
        if let Some(failure) = &run.failure {
            return Err(mlua::Error::runtime(format!(
                "not running: an earlier resource failed ({failure})"
            )));
        }
        let identity = identity_of(&params);
        let recorded = run.resources.len();
        match declare::<R>(lua, &mut run, params, line) {
            Ok(state) => {
                let handle = lua.create_table()?;
                for (key, value) in &state {
                    handle.raw_set(key.as_str(), to_lua(lua, value)?)?;
                }
                let known = R::PROPERTIES.iter().map(|p| p.to_string()).collect();
                strict(lua, &handle, R::TYPE, known)?;
                Ok(handle)
            }
            Err(e) => {
                let at = line.map(|l| format!(" at line {l}")).unwrap_or_default();
                let message = format!("{}{at}: {e:#}", R::TYPE);
                // Rejected before it could be checked: it still needs an event.
                if run.resources.len() == recorded {
                    let mut record = new_record(R::TYPE, identity, line);
                    record.status = Status::Failed;
                    record.error = Some(format!("{e:#}"));
                    run.resources.push(record);
                }
                run.failure = Some(message.clone());
                Err(mlua::Error::runtime(message))
            }
        }
    })?;
    core.set(R::TYPE, function)
}

fn new_record(kind: &'static str, name: String, line: Option<usize>) -> ResourceReport {
    ResourceReport {
        kind,
        name,
        line,
        status: Status::Unchanged,
        changes: vec![],
        error: None,
        started_at: now(),
        duration_ms: 0,
    }
}

fn is_sensitive(params: &LuaValue) -> bool {
    params
        .as_table()
        .and_then(|t| t.raw_get::<bool>("sensitive").ok())
        .unwrap_or(false)
}

/// Best-effort name for a declaration that could not be parsed.
fn identity_of(params: &LuaValue) -> String {
    let Some(table) = params.as_table() else {
        return String::new();
    };
    let keys: &[&str] = if is_sensitive(params) {
        &["name", "path"]
    } else {
        &["path", "name", "command"]
    };
    if let Some(name) = keys.iter().find_map(|k| table.raw_get::<String>(*k).ok()) {
        return name;
    }
    table
        .raw_get::<Vec<String>>("names")
        .map(|names| names.join(", "))
        .unwrap_or_default()
}

/// Validate, check and (outside check mode) apply one declaration.
fn declare<R: Resource>(
    lua: &Lua,
    run: &mut Run,
    params: LuaValue,
    line: Option<usize>,
) -> Result<State> {
    let sensitive = is_sensitive(&params);
    let resource: R = lua.from_value(params).map_err(|e| {
        // The message could quote a secret value.
        if sensitive {
            anyhow!("invalid parameters (details hidden because sensitive is set)")
        } else {
            anyhow!("invalid parameters: {e}")
        }
    })?;
    resource.validate()?;
    if command::interrupted() {
        bail!("interrupted");
    }
    for key in resource.keys() {
        if let Some(first) = run.declared.insert((R::TYPE, key.clone()), line) {
            let first = first.map(|l| format!(" at line {l}")).unwrap_or_default();
            bail!("{key} is already declared{first}");
        }
    }

    let started = Instant::now();
    let mut record = new_record(R::TYPE, resource.name(), line);

    let result = converge(&resource, &run.ctx, &mut record);
    run.ctx.pending |= record.status == Status::WouldChange;
    record.duration_ms = started.elapsed().as_millis() as u64;
    if let Err(e) = &result {
        record.status = Status::Failed;
        record.error = Some(format!("{e:#}"));
    }
    print_resource(&record);
    run.resources.push(record);
    result
}

fn converge<R: Resource>(
    resource: &R,
    ctx: &Context,
    record: &mut ResourceReport,
) -> Result<State> {
    record.changes = resource.check(ctx)?;
    let mut extra = State::new();
    if !record.changes.is_empty() {
        if ctx.check {
            record.status = Status::WouldChange;
        } else {
            extra = resource.apply(ctx, &record.changes)?;
            record.status = Status::Changed;
        }
    }
    let mut handle = resource.state()?;
    handle.extend(extra);
    handle.insert("changed".into(), (!record.changes.is_empty()).into());
    Ok(handle)
}

fn print_resource(record: &ResourceReport) {
    let label = match record.status {
        Status::Unchanged => return,
        Status::Changed => "changed",
        Status::WouldChange => "would change",
        Status::Failed => "FAILED",
    };
    let properties: Vec<&str> = record.changes.iter().map(|c| c.property).collect();
    println!(
        "{label}: {} {} ({})",
        record.kind,
        record.name,
        properties.join(", ")
    );
}
