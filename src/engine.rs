//! Runs a manifest: exposes resources to Lua and records what happened.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow, bail};
use mlua::serde::SerializeOptions;
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value as LuaValue, VmState};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::command;
use crate::project::Project;
use crate::report::{Change, Mode, Report, ResourceReport, SCHEMA_VERSION, Status, Summary};
use crate::resource::{Context, Resource, State, each_resource, field_names, file::sha256_hex};
use crate::secrets::{ENCRYPTED_EXTENSION, Session};
use crate::template;

/// Instructions for AI assistants, shipped in the binary so they match its version.
pub const SKILL: &str = include_str!("../skills/caravel/SKILL.md");

/// Luau type definitions for editors, matching this version's resources.
pub const TYPES: &str = include_str!("../types/caravel.d.luau");

/// Parameter descriptions for luau-lsp's `--docs`, matching [`TYPES`].
pub const TYPE_DOCS: &str = include_str!("../types/caravel.docs.json");

/// Where administrators put custom facts.
pub const FACTS_DIR: &str = "/etc/caravel/facts.d";

#[derive(Clone, Default)]
pub struct Options {
    pub check: bool,
    pub diff: bool,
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
}

impl Run {
    /// Have `callbacks` run at the end.
    fn enqueue(&mut self, callbacks: impl IntoIterator<Item = Function>, at: &Option<At>) {
        for callback in callbacks {
            self.queue.push(Queued {
                callback,
                at: at.clone(),
                chain: self.chain.clone(),
            });
        }
    }
}

impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// The Lua line that called the current Rust function.
fn caller(lua: &Lua) -> Option<At> {
    lua.inspect_stack(1, |d| {
        let source = d.source().source?;
        Some(At {
            file: source.strip_prefix('@')?.to_string(),
            line: d.current_line()?,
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
}

/// A method on a handle.
#[derive(Clone, PartialEq)]
struct Method {
    kind: &'static str,
    resource: String,
    action: &'static str,
}

/// What the engine needs to know about a type of resource, worked out once from its schema.
struct Kind {
    /// Names a handle can be indexed with.
    properties: Vec<String>,
    /// Whether it accepts `sensitive`, which is then set when a declaration holds a secret.
    sensitive: bool,
}

impl Kind {
    fn of<R: Resource>() -> Self {
        Self {
            properties: field_names::<R::Handle>(),
            sensitive: field_names::<R>().iter().any(|f| f == "sensitive"),
        }
    }
}

struct Run {
    ctx: Context,
    resources: Vec<ResourceReport>,
    /// Resources declared so far, with where each was declared.
    declared: HashMap<(&'static str, String), Option<At>>,
    /// Starts of keys that belong to one declaration, by resource type.
    exclusive: Vec<(&'static str, String, Option<At>)>,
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
}

/// A declaration can run Lua code of its own: functions called by its template.
const NESTED: &str = "a resource cannot be declared, restarted or reloaded while another is \
                      being declared, such as from a template";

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

/// The `facts` global. Reading a section that could not be gathered is an error that
/// says why. Any other unknown name reads as `nil`: it may be a custom fact that only
/// some hosts have.
///
/// `saved` is a facts file as it was read. A fact missing from it is then an error, where
/// `collected` would have an empty value.
fn facts_global(
    lua: &Lua,
    collected: &fact_rs::Collected,
    saved: Option<Value>,
) -> mlua::Result<Table> {
    let all = match saved {
        Some(saved) => saved,
        None => serde_json::to_value(&collected.facts).map_err(mlua::Error::external)?,
    };
    let Value::Object(mut facts) = all else {
        return Err(mlua::Error::runtime("the facts are not an object"));
    };
    let custom = &collected.facts.custom;
    facts.retain(|key, _| !custom.contains_key(key));
    let table = facts_table(lua, "facts", &facts)?;
    for (key, value) in custom {
        table.raw_set(key.as_str(), to_lua(lua, value)?)?;
    }
    let missing: HashMap<String, String> = collected
        .warnings
        .iter()
        .filter(|w| !w.fact.contains('.') && !facts.contains_key(&w.fact))
        .map(|w| (w.fact.clone(), w.message.clone()))
        .collect();
    let meta = lua.create_table()?;
    meta.set(
        "__index",
        lua.create_function(
            move |_, (_, key): (Table, String)| match missing.get(&key) {
                Some(why) => Err(mlua::Error::runtime(format!(
                    "facts.{key} is not available on this system: {why}"
                ))),
                None => Ok(LuaValue::Nil),
            },
        )?,
    )?;
    table.set_metatable(Some(meta))?;
    Ok(table)
}

/// Read a file made with `caravel facts --output json`.
fn read_facts(path: &Path) -> Result<(fact_rs::Collected, Value)> {
    let context = || {
        format!(
            "reading {}; make it with `caravel facts --output json`",
            path.display()
        )
    };
    let text = fs::read_to_string(path).with_context(context)?;
    let saved: Value = serde_json::from_str(&text).with_context(context)?;
    let mut collected = fact_rs::Collected::default();
    collected.facts = serde_json::from_value(saved.clone()).with_context(context)?;
    Ok((collected, saved))
}

/// Facts as Lua tables where a misspelled key is an error. A fact that is known but
/// unset reads as `nil`; tables keyed by device or mount point accept any key.
fn facts_table(lua: &Lua, path: &str, facts: &Map<String, Value>) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (key, value) in facts {
        match value {
            Value::Object(child) if !matches!(key.as_str(), "interfaces" | "mounts" | "disks") => {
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

/// Run a manifest or a Caravel directory and report the outcome.
///
/// Problems with the manifest or its resources are recorded in the report; `Err` means
/// the run could not be started at all.
pub fn apply(path: &Path, options: Options) -> Result<Report> {
    let project = Rc::new(Project::open(path)?);
    let code = fs::read_to_string(&project.entry)
        .with_context(|| format!("reading {}", project.entry.display()))?;

    let started = Instant::now();
    let started_at = now();
    let (collected, saved) = match &options.facts_file {
        Some(file) => read_facts(file).map(|(collected, saved)| (collected, Some(saved)))?,
        None => (fact_rs::collect_with_custom(&options.facts_dirs), None),
    };
    for warning in &collected.warnings {
        complain!("warning: fact {warning}");
    }
    let hostname = (collected.facts.network.as_ref())
        .and_then(|n| n.hostname.clone())
        .unwrap_or_default();

    let run = Rc::new(RefCell::new(Run {
        ctx: Context {
            check: options.check,
            diff: options.diff,
            base_dir: project.base.clone(),
            pending: false,
            secrets: Session::new(&project.base, &project.secrets, options.key_file),
            secret: false,
        },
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
    }));

    let outcome = execute(&run, &project, &code, &collected, saved);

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
    code: &str,
    collected: &fact_rs::Collected,
    saved: Option<Value>,
) -> mlua::Result<()> {
    let lua = Lua::new();
    let globals = lua.globals();

    let core = lua.create_table()?;
    macro_rules! register_all {
        ($($resource:ty),*) => { $(register::<$resource>(&lua, &core, run)?;)* };
    }
    each_resource!(register_all);
    let caravel = lua.create_table()?;
    caravel.set("core", core)?;
    add_secret_functions(&lua, &caravel, run)?;
    globals.set("caravel", caravel)?;
    globals.set("facts", facts_global(&lua, collected, saved)?)?;
    // Lets Ctrl-C stop a loop that never reaches a resource.
    lua.set_interrupt(|_| {
        if command::interrupted() {
            Err(mlua::Error::runtime("interrupted"))
        } else {
            Ok(VmState::Continue)
        }
    });

    globals.set("require", require_function(&lua, project)?)?;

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

    let outcome = lua
        .load(code)
        .set_name(format!("@{}", project.relative(&project.entry)))
        .exec();
    let flushed = flush(run, outcome.is_ok());
    outcome.and(flushed)
}

/// `caravel.secret` decrypts a value from the file that calls it. `caravel.encrypt` only
/// marks a value for `caravel secrets encrypt`, so running one is a mistake.
fn add_secret_functions(lua: &Lua, caravel: &Table, run: &Rc<RefCell<Run>>) -> mlua::Result<()> {
    let session = Rc::clone(&run.borrow().ctx.secrets);
    let validate_only = run.borrow().validate_only;
    caravel.set(
        "secret",
        lua.create_function(move |lua, value: String| {
            if validate_only {
                return Ok("(secret)".to_string());
            }
            let at = caller(lua)
                .ok_or_else(|| mlua::Error::runtime("caravel.secret was not called from a file"))?;
            session
                .value(&at.file, &value)
                .map_err(|e| mlua::Error::runtime(format!("{e:#}")))
        })?,
    )?;
    caravel.set(
        "encrypt",
        lua.create_function(|lua, _: MultiValue| -> mlua::Result<()> {
            let file = caller(lua).map_or_else(|| "<file>".to_string(), |at| at.file);
            Err(mlua::Error::runtime(format!(
                "this value is not encrypted yet: run `caravel secrets encrypt {file}`"
            )))
        })?,
    )
}

/// `print`, with secrets masked.
fn masked_print(lua: &Lua, secrets: Rc<Session>) -> mlua::Result<Function> {
    let tostring: Function = lua.globals().get("tostring")?;
    lua.create_function(move |_, values: MultiValue| {
        let parts = values
            .into_iter()
            .map(|v| tostring.call::<String>(v))
            .collect::<mlua::Result<Vec<_>>>()?;
        say!("{}", secrets.mask(&parts.join("\t")));
        Ok(())
    })
}

/// Remove decrypted values from everything the report will show or store. Facts come
/// from the host, not from secrets, and are left alone.
fn mask_report(secrets: &Session, report: &mut Report) {
    fn mask_value(secrets: &Session, value: &mut Value) {
        match value {
            Value::String(s) => *s = secrets.mask(s),
            Value::Array(list) => list.iter_mut().for_each(|v| mask_value(secrets, v)),
            Value::Object(map) => map.values_mut().for_each(|v| mask_value(secrets, v)),
            _ => {}
        }
    }
    if let Some(error) = &mut report.error {
        *error = secrets.mask(error);
    }
    for resource in &mut report.resources {
        resource.name = secrets.mask(&resource.name);
        if let Some(error) = &mut resource.error {
            *error = secrets.mask(error);
        }
        for change in &mut resource.changes {
            mask_value(secrets, &mut change.old);
            mask_value(secrets, &mut change.new);
        }
    }
}

/// Whether any text in a declaration is, or comes from, a secret.
fn holds_secret(secrets: &Session, value: &LuaValue, depth: usize) -> bool {
    match value {
        LuaValue::String(s) => s.to_str().is_ok_and(|s| secrets.contains_secret(&s)),
        LuaValue::Table(table) if depth < 32 => table
            .pairs::<LuaValue, LuaValue>()
            .flatten()
            .any(|(_, v)| holds_secret(secrets, &v, depth + 1)),
        _ => false,
    }
}

/// Turn a `File`'s `template` and `vars` into its `content`.
fn render_template<R: Resource>(lua: &Lua, run: &mut Run, params: LuaValue) -> Result<LuaValue> {
    let LuaValue::Table(table) = &params else {
        return Ok(params);
    };
    let template: LuaValue = table.raw_get("template")?;
    if R::TYPE != "File" || template.is_nil() {
        return Ok(params);
    }
    let LuaValue::String(template) = template else {
        bail!("template must be a path");
    };
    let name = template.to_str()?.to_string();
    for other in ["content", "source"] {
        if table.contains_key(other)? {
            bail!("set only one of content, source and template");
        }
    }
    let vars = match table.raw_get("vars")? {
        LuaValue::Nil => None,
        LuaValue::Table(vars) => Some(vars),
        _ => bail!("vars must be a table, such as {{ port = 80 }}"),
    };
    // Vars holding a secret make the file sensitive, however the template changes it.
    let secrets = Rc::clone(&run.ctx.secrets);
    let secret_vars = vars
        .as_ref()
        .is_some_and(|v| holds_secret(&secrets, &LuaValue::Table(v.clone()), 0));
    let path = run.ctx.base_dir.join(&name);
    let text = fs::read_to_string(&path)
        .with_context(|| format!("reading template {}", path.display()))?;
    let facts: LuaValue = lua.globals().raw_get("facts")?;
    let content = template::render(lua, &name, &text, vars, &facts)?;

    let copy = lua.create_table()?;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        copy.raw_set(key, value)?;
    }
    let set = |key: &str, value: LuaValue| copy.raw_set(key, value);
    set("template", LuaValue::Nil)?;
    set("vars", LuaValue::Nil)?;
    let content = lua.create_string(content)?;
    set("content", LuaValue::String(content))?;
    if secret_vars {
        run.ctx.secret = true;
        set("sensitive", LuaValue::Boolean(true))?;
    }
    Ok(LuaValue::Table(copy))
}

/// Note whether a declaration holds a secret, and turn on `sensitive` where the
/// resource has it, so that no diff, command or output is shown.
fn protect(lua: &Lua, run: &mut Run, kind: &Kind, params: LuaValue) -> Result<LuaValue> {
    let secrets = Rc::clone(&run.ctx.secrets);
    let LuaValue::Table(table) = &params else {
        run.ctx.secret = false;
        return Ok(params);
    };
    let encrypted_source = table
        .raw_get::<String>("source")
        .is_ok_and(|s| s.ends_with(&format!(".{ENCRYPTED_EXTENSION}")));
    let marked = table.raw_get::<bool>("sensitive").unwrap_or(false);
    run.ctx.secret =
        encrypted_source || holds_secret(&secrets, &params, 0) || (marked && run.ctx.secret);
    if !run.ctx.secret || !kind.sensitive {
        return Ok(params);
    }
    let copy = lua.create_table()?;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        copy.raw_set(key, value)?;
    }
    copy.raw_set("sensitive", true)?;
    Ok(LuaValue::Table(copy))
}

/// `require("roles/web")`: run a file from the base directory once and hand every
/// caller the value it returned.
fn require_function(lua: &Lua, project: &Rc<Project>) -> mlua::Result<Function> {
    let project = Rc::clone(project);
    let loaded: Rc<RefCell<HashMap<PathBuf, LuaValue>>> = Rc::default();
    let loading: Rc<RefCell<HashSet<PathBuf>>> = Rc::default();
    lua.create_function(move |lua, name: String| {
        let fail = |e: anyhow::Error| mlua::Error::runtime(format!("{e:#}"));
        let path = project.module(&name).map_err(fail)?;
        if let Some(value) = loaded.borrow().get(&path) {
            return Ok(value.clone());
        }
        let code = fs::read_to_string(&path)
            .map_err(|e| fail(anyhow!("reading {}: {e}", path.display())))?;
        if !loading.borrow_mut().insert(path.clone()) {
            return Err(fail(anyhow!(
                "require({name:?}) is circular: it is still loading"
            )));
        }
        let result = lua
            .load(code)
            .set_name(format!("@{}", project.relative(&path)))
            .eval::<MultiValue>();
        loading.borrow_mut().remove(&path);
        // As in Lua, a file that returns nothing yields `true`.
        let value = match result?.into_iter().next() {
            None | Some(LuaValue::Nil) => LuaValue::Boolean(true),
            Some(value) => value,
        };
        loaded.borrow_mut().insert(path, value.clone());
        Ok(value)
    })
}

/// Run the queued `on_change` callbacks. After a failure they are only reported as not run.
///
/// Each runs once however many resources queued it. If a callback changes something that
/// queues one which has already run, that one runs again: a service restarted for its new
/// configuration must restart once more for the program built after that. It does not run
/// again because of itself, which would never end.
fn flush(run: &Rc<RefCell<Run>>, script_succeeded: bool) -> mlua::Result<()> {
    // How long the queue was when each callback last ran. It covers all entries before that.
    let mut covered: HashMap<usize, usize> = HashMap::new();
    let mut error = None;
    let mut next = 0;
    loop {
        // Callbacks may queue more, so the borrow is not held while one runs.
        let (callback, at, method) = {
            let mut run = run.borrow_mut();
            let index = next;
            let Some(Queued {
                callback,
                at,
                mut chain,
            }) = run.queue.get(index).cloned()
            else {
                run.queue.clear();
                break;
            };
            next += 1;
            let id = callback.to_pointer() as usize;
            if chain.contains(&id) || covered.get(&id).is_some_and(|end| index < *end) {
                continue;
            }
            let method = run.actions.get(&id).cloned();
            // A restart does what a reload would, if it comes later or came after this
            // reload was queued.
            if let Some(reload) = method.as_ref().filter(|m| m.action == "reload") {
                let restart = Method {
                    action: "restart",
                    ..reload.clone()
                };
                let superseded = run.queue.iter().enumerate().any(|(i, queued)| {
                    let id = queued.callback.to_pointer() as usize;
                    run.actions.get(&id) == Some(&restart)
                        && (i > index || covered.get(&id).is_some_and(|end| index < *end))
                });
                if superseded {
                    continue;
                }
            }
            covered.insert(id, run.queue.len());
            chain.push(id);
            run.chain = chain;
            run.queued_at = at.clone();
            (callback, at, method)
        };
        let stopped = !script_succeeded || error.is_some() || run.borrow().failure.is_some();
        if stopped {
            let mut record = match method {
                Some(method) => {
                    let mut record = new_record(method.kind, method.resource, &at);
                    record
                        .changes
                        .push(Change::new(method.action, Value::Null, Value::Null));
                    record
                }
                None => new_record("Callback", "on_change function".into(), &at),
            };
            record.status = Status::Skipped;
            print_resource(&run.borrow().ctx.secrets, &record);
            run.borrow_mut().resources.push(record);
        } else if let Err(e) = callback.call::<()>(()) {
            error = Some(e);
        }
    }
    let mut run = run.borrow_mut();
    run.queued_at = None;
    run.chain.clear();
    error.map_or(Ok(()), Err)
}

/// Separate `on_change` from the resource's own parameters.
fn split_on_change(lua: &Lua, params: LuaValue) -> Result<(LuaValue, Vec<Function>)> {
    let LuaValue::Table(table) = &params else {
        return Ok((params, vec![]));
    };
    let value: LuaValue = table.raw_get("on_change")?;
    let wrong = || anyhow!("on_change takes a function such as svc.reload, or a list of them");
    let callbacks = match value {
        LuaValue::Nil => return Ok((params, vec![])),
        LuaValue::Function(f) => vec![f],
        LuaValue::Table(list) => {
            let length = list.raw_len();
            let entries = list.pairs::<LuaValue, LuaValue>().count();
            if entries != length {
                return Err(wrong());
            }
            list.sequence_values::<LuaValue>()
                .map(|v| match v {
                    Ok(LuaValue::Function(f)) => Ok(f),
                    _ => Err(wrong()),
                })
                .collect::<Result<_>>()?
        }
        _ => return Err(wrong()),
    };
    let copy = lua.create_table()?;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        copy.raw_set(key, value)?;
    }
    copy.raw_set("on_change", LuaValue::Nil)?;
    Ok((LuaValue::Table(copy), callbacks))
}

/// Build the Lua table returned for a declaration, including its methods.
fn make_handle<R: Resource + 'static>(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    kind: &Rc<Kind>,
    resource: Rc<R>,
    state: &State,
    callbacks: Vec<Function>,
) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    for (key, value) in state {
        handle.raw_set(key.as_str(), to_lua(lua, value)?)?;
    }
    let name = resource.name();
    let handles = lua.named_registry_value::<Table>(HANDLES)?;
    let key = handles.raw_len() + 1;
    let callbacks: Rc<[Function]> = callbacks.into();
    for &action in R::ACTIONS {
        let run_ref = Rc::clone(run);
        let kind = Rc::clone(kind);
        let resource = Rc::clone(&resource);
        let callbacks = Rc::clone(&callbacks);
        // Extra arguments are ignored, so `svc:reload()` works like `svc.reload()`.
        let method = lua.create_function(move |lua, _: MultiValue| {
            perform(lua, &run_ref, &kind, &*resource, action, key, &callbacks)
        })?;
        run.borrow_mut().actions.insert(
            method.to_pointer() as usize,
            Method {
                kind: R::TYPE,
                resource: name.clone(),
                action,
            },
        );
        handle.raw_set(action, method)?;
    }
    debug_assert!(
        state.keys().all(|k| kind.properties.contains(k)),
        "{} returns an undocumented property",
        R::TYPE
    );
    strict(lua, &handle, R::TYPE, kind.properties.clone())?;
    handles.raw_set(key, &handle)?;
    Ok(handle)
}

/// Run one method call on a handle, as its own report entry.
fn perform<R: Resource>(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    kind: &Kind,
    resource: &R,
    action: &'static str,
    key: usize,
    callbacks: &[Function],
) -> mlua::Result<()> {
    let at = caller(lua);
    let Ok(mut run) = run.try_borrow_mut() else {
        return Err(mlua::Error::runtime(NESTED));
    };
    if let Some(failure) = &run.failure {
        return Err(mlua::Error::runtime(format!(
            "not running: an earlier resource failed ({failure})"
        )));
    }
    if run.validate_only {
        return Ok(());
    }
    let at = at.or_else(|| run.queued_at.clone());
    let started = Instant::now();
    let mut record = new_record(R::TYPE, resource.name(), &at);
    let result = (|| -> Result<State> {
        let mut extra = State::new();
        record.changes = resource.check_action(&run.ctx, action)?;
        if !record.changes.is_empty() {
            if run.ctx.check {
                record.status = Status::WouldChange;
            } else {
                extra = resource.apply_action(action, &record.changes)?;
                record.status = Status::Changed;
            }
        }
        let mut state = resource.state()?;
        state.extend(extra);
        Ok(state)
    })();
    record.duration_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(state) => {
            let changed = record.status != Status::Unchanged;
            if changed {
                run.enqueue(callbacks.iter().cloned(), &at);
            }
            run.ctx.pending |= record.status == Status::WouldChange;
            print_resource(&run.ctx.secrets, &record);
            run.resources.push(record);
            let handle: Table = lua.named_registry_value::<Table>(HANDLES)?.raw_get(key)?;
            for property in &kind.properties {
                if property != "changed" && !R::ACTIONS.contains(&property.as_str()) {
                    let value = match state.get(property) {
                        Some(value) => to_lua(lua, value)?,
                        None => LuaValue::Nil,
                    };
                    handle.raw_set(property.as_str(), value)?;
                }
            }
            if changed {
                handle.raw_set("changed", true)?;
            }
            Ok(())
        }
        Err(e) => {
            record.status = Status::Failed;
            record.error = Some(format!("{e:#}"));
            let message = format!("{} {action}{}: {e:#}", R::TYPE, at_suffix(&at));
            print_resource(&run.ctx.secrets, &record);
            run.resources.push(record);
            run.failure = Some(message.clone());
            Err(mlua::Error::runtime(message))
        }
    }
}

fn register<R: Resource + 'static>(
    lua: &Lua,
    core: &Table,
    run: &Rc<RefCell<Run>>,
) -> mlua::Result<()> {
    let shared = Rc::clone(run);
    let kind = Rc::new(Kind::of::<R>());
    let function = lua.create_function(move |lua, params: LuaValue| {
        let at = caller(lua);
        let Ok(mut run) = shared.try_borrow_mut() else {
            return Err(mlua::Error::runtime(NESTED));
        };
        if let Some(failure) = &run.failure {
            return Err(mlua::Error::runtime(format!(
                "not running: an earlier resource failed ({failure})"
            )));
        }
        let identity = identity_of(&params);
        let recorded = run.resources.len();
        match declare::<R>(lua, &mut run, &kind, params, &at) {
            Ok((resource, state, callbacks)) => {
                // Validation runs every callback, so that examples in them are checked.
                if run.validate_only || state.get("changed") == Some(&Value::Bool(true)) {
                    run.enqueue(callbacks.iter().cloned(), &at);
                }
                drop(run);
                make_handle(lua, &shared, &kind, Rc::new(resource), &state, callbacks)
            }
            Err(e) => {
                let message = format!("{}{}: {e:#}", R::TYPE, at_suffix(&at));
                // Rejected before it could be checked: it still needs an event.
                if run.resources.len() == recorded {
                    let mut record = new_record(R::TYPE, identity, &at);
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

fn new_record(kind: &'static str, name: String, at: &Option<At>) -> ResourceReport {
    ResourceReport {
        kind,
        name,
        file: at.as_ref().map(|a| a.file.clone()),
        line: at.as_ref().map(|a| a.line),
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
        &["path", "name", "command", "user"]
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
    kind: &Kind,
    params: LuaValue,
    at: &Option<At>,
) -> Result<(R, State, Vec<Function>)> {
    let (params, callbacks) = split_on_change(lua, params)?;
    run.ctx.secret = false;
    let params = render_template::<R>(lua, run, params)?;
    let params = protect(lua, run, kind, params)?;
    if let Some(table) = params.as_table() {
        R::check_params(table)?;
    }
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
    if let Some(start) = resource.exclusive() {
        let mut declared = run.declared.iter();
        let taken = declared.find(|((kind, key), _)| *kind == R::TYPE && key.starts_with(&start));
        if let Some(((_, key), first)) = taken {
            bail!(
                "{key} is declared{}, and exact would remove it; list it here instead",
                at_suffix(first)
            );
        }
        refuse_exclusive::<R>(run, &start)?;
    }
    for key in resource.keys() {
        refuse_exclusive::<R>(run, &key)?;
        if let Some(first) = run.declared.insert((R::TYPE, key.clone()), at.clone()) {
            bail!("{key} is already declared{}", at_suffix(&first));
        }
    }
    if let Some(start) = resource.exclusive() {
        run.exclusive.push((R::TYPE, start, at.clone()));
    }
    if let Some((dir, source)) = resource.purges(&run.ctx) {
        run.purged.push((dir, source, at.clone()));
    }
    refuse_purged(run)?;

    if run.validate_only {
        let state = State::from_iter([("changed".to_string(), Value::Bool(false))]);
        return Ok((resource, state, callbacks));
    }

    let started = Instant::now();
    let mut record = new_record(R::TYPE, resource.name(), at);

    let result = converge(&resource, &run.ctx, &mut record);
    run.ctx.pending |= record.status == Status::WouldChange;
    record.duration_ms = started.elapsed().as_millis() as u64;
    if let Err(e) = &result {
        record.status = Status::Failed;
        record.error = Some(format!("{e:#}"));
    }
    print_resource(&run.ctx.secrets, &record);
    run.resources.push(record);
    result.map(|state| (resource, state, callbacks))
}

fn refuse_exclusive<R: Resource>(run: &Run, key: &str) -> Result<()> {
    let mut all = run.exclusive.iter();
    match all.find(|(kind, start, _)| *kind == R::TYPE && key.starts_with(start)) {
        Some((_, start, at)) => bail!(
            "{} has an exact declaration{}; list everything there",
            start.trim_end_matches([':', ' ']),
            at_suffix(at)
        ),
        None => Ok(()),
    }
}

/// A purge would delete a file declared on its own, which would then come back on every run.
fn refuse_purged(run: &Run) -> Result<()> {
    for (dir, source, at) in &run.purged {
        for (kind, key) in run.declared.keys() {
            if *kind != "File" {
                continue;
            }
            let Ok(inside) = Path::new(key).strip_prefix(dir) else {
                continue;
            };
            if !inside.as_os_str().is_empty() && fs::symlink_metadata(source.join(inside)).is_err()
            {
                bail!(
                    "{key} is declared, but {} is purged{} and its source does not have that \
                     file; add it there, or do not purge",
                    dir.display(),
                    at_suffix(at)
                );
            }
        }
    }
    Ok(())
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

/// How many members of one resource, such as files in a folder, are listed on screen.
const MEMBERS_SHOWN: usize = 20;

fn print_resource(secrets: &Session, record: &ResourceReport) {
    let label = match record.status {
        Status::Unchanged => return,
        Status::Changed => "changed",
        Status::WouldChange => "would change",
        Status::Failed => "FAILED",
        Status::Skipped => "not run",
    };
    // What changed in the resource itself, then in each of its members.
    let mut parts: Vec<(Option<&str>, Vec<&str>)> = vec![];
    for change in &record.changes {
        let item = change.item.as_deref();
        // Deleting is worth more than the name of the property.
        let what = if item.is_some() && change.property == "ensure" && change.new == "absent" {
            "removed"
        } else {
            change.property
        };
        match parts.last_mut().filter(|(last, _)| *last == item) {
            Some((_, properties)) => properties.push(what),
            None => parts.push((item, vec![what])),
        }
    }
    let mut shown: Vec<String> = (parts.iter().take(MEMBERS_SHOWN))
        .map(|(item, properties)| match item {
            Some(item) => format!("{}: {}", secrets.mask(item), properties.join(", ")),
            None => properties.join(", "),
        })
        .collect();
    if parts.len() > MEMBERS_SHOWN {
        shown.push(format!("and {} more", parts.len() - MEMBERS_SHOWN));
    }
    say!(
        "{label}: {} {} ({})",
        record.kind,
        secrets.mask(&record.name),
        shown.join("; ")
    );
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
