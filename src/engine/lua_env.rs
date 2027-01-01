//! What manifests find in Lua: `facts`, `require`, `print` and secrets.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::mem::discriminant;
use std::path::PathBuf;
use std::rc::Rc;

use anyhow::anyhow;
use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};
use serde_json::{Map, Value};

use super::facts::fact_maps;
use super::handle::{Found, Reader};
use super::run::{Run, caller};
use super::{COMMAND_LINE, to_lua};
use crate::config;
use crate::project::{EXTENSION, Project};
use crate::report::Certain;
use crate::resource::{Kind, UNKNOWN};
use crate::secrets::{MASK, Session};

/// The `facts` global. Reading a section that could not be gathered is an error that
/// says why. Any other unknown name reads as `nil`: it may be a custom fact that only
/// some hosts have.
///
/// `saved` is a facts file as it was read. A fact missing from it is then an error, where
/// `collected` would have an empty value.
pub(super) fn facts_global(
    lua: &Lua,
    collected: &fact_rs::Collected,
    saved: Option<&Value>,
) -> mlua::Result<Table> {
    let all = match saved {
        Some(saved) => saved.clone(),
        None => serde_json::to_value(&collected.facts).map_err(mlua::Error::external)?,
    };
    let Value::Object(mut facts) = all else {
        return Err(mlua::Error::runtime("the facts are not an object"));
    };
    let custom = &collected.facts.custom;
    let own = facts.get(super::OWN_FACTS).cloned();
    facts.retain(|key, _| !custom.contains_key(key));
    let table = facts_table(lua, "facts", &facts, &fact_maps())?;
    for (key, value) in custom {
        table.raw_set(key.as_str(), to_lua(lua, value)?)?;
    }
    if let Some(Value::Object(own)) = own {
        let own = facts_table(lua, "facts.caravel", &own, &HashSet::new())?;
        table.raw_set(super::OWN_FACTS, own)?;
    }
    let missing: HashMap<String, String> = collected
        .warnings
        .iter()
        .filter(|w| !w.fact.contains('.') && !facts.contains_key(&w.fact))
        .map(|w| (w.fact.clone(), w.message.clone()))
        .collect();
    on_missing(lua, &table, move |key| match missing.get(key) {
        Some(why) => Err(mlua::Error::runtime(format!(
            "facts.{key} is not available on this system: {why}"
        ))),
        None => Ok(()),
    })?;
    Ok(table)
}

/// Facts as Lua tables where a misspelled key is an error. A fact that is known but
/// unset reads as `nil`; those in `maps`, such as `mounts`, accept any key.
fn facts_table(
    lua: &Lua,
    path: &str,
    facts: &Map<String, Value>,
    maps: &HashSet<String>,
) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    for (key, value) in facts {
        match value {
            Value::Object(child) if !maps.contains(key) => {
                table.raw_set(
                    key.as_str(),
                    facts_table(lua, &format!("{path}.{key}"), child, maps)?,
                )?;
            }
            _ => table.raw_set(key.as_str(), to_lua(lua, value)?)?,
        }
    }
    strict(lua, &table, path, facts.keys().cloned().collect())?;
    Ok(table)
}

/// Make reading a key outside `known` an error.
pub(super) fn strict(lua: &Lua, table: &Table, what: &str, known: Vec<String>) -> mlua::Result<()> {
    let what = what.to_string();
    on_missing(lua, table, move |key| {
        if known.iter().any(|k| k == key) {
            Ok(())
        } else {
            Err(mlua::Error::runtime(format!("{what} has no '{key}'")))
        }
    })
}

/// What the properties of a handle read as while nothing is looked at, which is empty in a run.
pub(super) type StandIns = Map<String, Value>;

/// [`Kind::stand_ins`] when validating. A property with the name of a parameter is what was `given` for it.
pub(super) fn stand_ins(run: &Run, kind: &Kind, given: Option<&Table>) -> mlua::Result<StandIns> {
    if run.purpose.looks() {
        return Ok(StandIns::new());
    }
    let mut all = kind.stand_ins();
    for (name, value) in &mut all {
        let given: Option<LuaValue> = given.map(|t| t.raw_get(name.as_str())).transpose()?;
        let given = given.and_then(|given| serde_json::to_value(given).ok());
        if let Some(given) = given.filter(|g| discriminant(g) == discriminant(value)) {
            *value = given;
        }
    }
    Ok(all)
}

/// In a check, what the texts of a handle read as that are not there yet, as the resource would change. A real run may find a value there. The
/// others stay `nil`: nobody could tell a number that was made up from a real one.
pub(super) fn not_yet(kind: &Kind, given: Option<&Table>) -> mlua::Result<StandIns> {
    let mut all = StandIns::new();
    for name in kind.texts() {
        let given: Option<LuaValue> = given.map(|t| t.raw_get(name.as_str())).transpose()?;
        let value = match given {
            Some(LuaValue::String(text)) => text.to_string_lossy().into(),
            _ => UNKNOWN.into(),
        };
        all.insert(name, value);
    }
    // Code that goes through a list must not fail because of a check.
    for name in kind.properties.iter().filter(|name| kind.is_list(name)) {
        all.insert(name.clone(), Value::Array(vec![]));
    }
    Ok(all)
}

#[allow(clippy::too_many_arguments)]
/// The same for the handle of a resource, whose properties can have no value yet in check mode. `changed`
/// is not in the table, to see who asks for it: see [`Reactions::reads`](super::reactions::Reactions::reads). It is the
/// ID of the resource, and whether it changed, or `None` if it is only read.
pub(super) fn strict_handle(
    lua: &Lua,
    run: &Run,
    handle: &Table,
    kind: &Kind,
    changed: Option<(String, Rc<Cell<bool>>)>,
    unread: StandIns,
    reader: Option<Rc<Reader>>,
) -> mlua::Result<()> {
    let (reads, asked) = (Rc::clone(&run.reactions.reads), Rc::clone(&run.asked));
    handle.raw_set("changed", LuaValue::Nil)?;
    let (name, known) = (kind.name.clone(), kind.properties.clone());
    let only_read: Vec<_> = kind
        .actions
        .iter()
        .map(String::from)
        .chain(["changed".into()])
        .collect();
    let unknown = run.ctx.check.then(|| Rc::clone(&run.unknown));
    let meta = lua.create_table()?;
    let index = lua.create_function(move |lua, (_, key): (Table, String)| {
        if changed.is_none() && only_read.contains(&key) {
            return Err(mlua::Error::runtime(format!(
                "`get` only reads, so what it returns has no '{key}'; declare the resource for that"
            )));
        }
        if let (Some((id, changed)), "changed") = (&changed, &*key) {
            reads.borrow_mut().push(id.clone());
            asked.set(true);
            return Ok(LuaValue::Boolean(changed.get()));
        }
        if !known.contains(&key) {
            return Err(mlua::Error::runtime(format!("{name} has no '{key}'")));
        }
        let found = match &reader {
            Some(reader) => reader
                .read(&key)
                .map_err(|e| lua_error(e.context(format!("{name}: {key}"))))?,
            None => Found::Unknown(unread.get(&key).cloned()),
        };
        let value = match found {
            Found::Value(value) if !value.is_null() => return to_lua(lua, &value),
            Found::Value(_) => None,
            Found::Unknown(instead) => instead,
        };
        if let Some(unknown) = &unknown {
            unknown.set(true);
        }
        // A table of its own for each, as code may change it.
        value.map_or(Ok(LuaValue::Nil), |value| to_lua(lua, &value))
    })?;
    meta.set("__index", index)?;
    handle.set_metatable(Some(meta))
}

/// Decide whether reading a key that `table` does not have gives `nil` or an error.
pub(super) fn on_missing(
    lua: &Lua,
    table: &Table,
    decide: impl Fn(&str) -> mlua::Result<()> + 'static,
) -> mlua::Result<()> {
    let meta = lua.create_table()?;
    let index = lua.create_function(move |_, (_, key): (Table, String)| decide(&key))?;
    meta.set("__index", index)?;
    table.set_metatable(Some(meta))
}

/// An error for Lua, with everything that led to it.
pub(super) fn lua_error(error: anyhow::Error) -> mlua::Error {
    let message = format!("{error:#}");
    match error.is::<Certain>() {
        true => mlua::Error::external(Certain(message)),
        false => mlua::Error::runtime(message),
    }
}

fn has_place(text: &str) -> bool {
    text.contains(&format!(".{EXTENSION}:")) || text.starts_with(&format!("{COMMAND_LINE}:"))
}

/// The place that a message of [`first_cause`] starts with, such as `init.cvl:3`.
pub(super) fn place_of(message: &str) -> Option<&str> {
    let (place, _) = message.split_once(": ")?;
    let (file, line) = place.rsplit_once(':')?;
    let known = has_place(place) && !file.contains('\n') && line.parse::<usize>().is_ok();
    known.then_some(place)
}

/// The message of an error in Lua code, without the traceback through Caravel.
pub(super) fn first_cause(error: &mlua::Error) -> String {
    let (message, trace) = match error {
        mlua::Error::CallbackError { cause, traceback } => (first_cause(cause), traceback.as_str()),
        mlua::Error::RuntimeError(text) => match text.split_once("\nstack traceback:") {
            Some((message, trace)) => (message.to_string(), trace),
            None => (text.clone(), ""),
        },
        other => (other.to_string(), ""),
    };
    let message = message.replace(
        "attempt to modify a readonly table",
        "this cannot be changed by assigning to it; to change a resource, declare it with the new value",
    );
    // Luau starts its own messages with the line, but not those that come from Caravel.
    let line = (trace.lines().map(str::trim)).find(|l| has_place(l));
    let place = line.and_then(|l| l.split(": ").next());
    match place.filter(|_| !has_place(&message)) {
        Some(place) => format!("{place}: {message}"),
        None => message,
    }
}

/// Whether an error in Lua code comes from a [`Certain`] one.
pub(super) fn is_certain(error: &mlua::Error) -> bool {
    match error {
        mlua::Error::CallbackError { cause, .. } => is_certain(cause),
        mlua::Error::ExternalError(cause) => cause.is::<Certain>(),
        _ => false,
    }
}

/// `caravel.unlock` has the key for the values in the file that calls it, which `caravel.secret` decrypts. `caravel.encrypt` only
/// marks a value for `caravel secrets encrypt`, so running one is a mistake.
pub(super) fn add_secret_functions(
    lua: &Lua,
    caravel: &Table,
    run: &Rc<RefCell<Run>>,
) -> mlua::Result<()> {
    let session = Rc::clone(&run.borrow().ctx.secrets);
    let reads = run.borrow().purpose.reads_secrets();
    caravel.set(
        "secret",
        lua.create_function(move |lua, value: String| {
            if !reads {
                return Ok(MASK.to_string());
            }
            let at = caller(lua)
                .ok_or_else(|| mlua::Error::runtime("caravel.secret was not called from a file"))?;
            session.value(&at.file, &value).map_err(lua_error)
        })?,
    )?;
    let session = Rc::clone(&run.borrow().ctx.secrets);
    caravel.set(
        "unlock",
        lua.create_function(move |lua, call: Table| {
            if !reads {
                return Ok(());
            }
            let at = caller(lua)
                .ok_or_else(|| mlua::Error::runtime("caravel.unlock was not called from a file"))?;
            session.unlock(&at.file, call.get("key")?);
            Ok(())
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

/// Luau turns `` `port = {x}` `` into `("port = %*"):format(x)`, where `%*` takes any value: `nil`
/// would become the text "nil", and a table its address. This makes both an error. The message
/// shows only the text of the code, never a value, as that may be secret.
const FORMAT: &str = r#"
local unknown = ...
local error = error
local format = string.format
local function shown(text)
  text = string.gsub(text, "%%%%", "%%")
  return text
end
string.format = function(text, ...)
  local at, start, count = 1, 1, 0
  while type(text) == "string" do
    local from, to, kind = string.find(text, "%%[^%a%%*]*(.)", at)
    if not from then break end
    at = to + 1
    if kind == "%" then continue end
    count += 1
    if kind == "*" and count <= select('#', ...) then
      local value = select(count, ...)
      local what = type(value)
      local readable = what ~= "nil" and what ~= "function"
        and (what ~= "table" or (getmetatable(value) or {}).__tostring ~= nil)
      if not readable and not (what == "nil" and unknown()) then
        local before = string.match(string.sub(text, start, from - 1), "[^\n]*$")
        if #before > 40 then
          before = "..." .. string.gsub(string.sub(before, -40), "^[\128-\191]+", "")
        elseif start > 1 and start + #before == from then
          before = "..." .. before
        end
        local after = string.match(text, "^[^%%\n]*", at)
        if #after > 20 then
          after = string.gsub(string.sub(after, 1, 20), "[\192-\255][\128-\191]*$", "") .. "..."
        end
        local is = if what == "nil" then "nil" else "a " .. what
        local hint = (getmetatable(value) or {}).__hint or ""
        error(`a value in this text is {is}: \`{shown(before)}\{{what}}{shown(after)}\`{hint}`, 2)
      end
    end
    start = at
  end
  local ok, result = pcall(format, text, ...)
  if not ok then error(string.gsub(result, "^caravel:%d+: ", ""), 2) end
  return result
end
"#;

/// Refuse text with a missing value in it. `unknown` is whether a value may be missing only because
/// this is a check: see [`Run::unknown`].
pub(super) fn refuse_missing_values(lua: &Lua, unknown: &Rc<Cell<bool>>) -> mlua::Result<()> {
    let unknown = Rc::clone(unknown);
    let unknown = lua.create_function(move |_, ()| Ok(unknown.get()))?;
    lua.load(FORMAT).set_name("=caravel").call(unknown)
}

/// Lua's own `error` and `assert`, which also note that they were called: code that gives up by itself is no mistake. Once such an
/// error is caught, it is over, and what fails later may be a mistake again.
const GIVING_UP: &str = r#"
local gave_up = ...
local error, assert, pcall, xpcall, resume = error, assert, pcall, xpcall, coroutine.resume
local function caught(...)
  gave_up(false)
  return ...
end
_G.pcall = function(...) return caught(pcall(...)) end
_G.xpcall = function(...) return caught(xpcall(...)) end
coroutine.resume = function(...) return caught(resume(...)) end
_G.error = function(message, level)
  gave_up(true)
  level = level or 1
  error(message, if level > 0 then level + 1 else 0)
end
_G.assert = function(...)
  if select('#', ...) > 0 and not (...) then
    gave_up(true)
    local message = select(2, ...)
    -- At the line that called this, and not at this one.
    error(if message == nil then "assertion failed!" else message, 2)
  end
  return assert(...)
end
"#;

pub(super) fn notice_giving_up(lua: &Lua, gave_up: &Rc<Cell<bool>>) -> mlua::Result<()> {
    let gave_up = Rc::clone(gave_up);
    let note = lua.create_function(move |_, now: bool| {
        gave_up.set(now);
        Ok(())
    })?;
    lua.load(GIVING_UP).set_name("=caravel").call(note)
}

/// `print`, with secrets masked.
pub(super) fn masked_print(lua: &Lua, secrets: Rc<Session>) -> mlua::Result<Function> {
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

/// `require("roles/web")`: run a file from the base directory, or that of a module, once and
/// hand every caller the value it returned. With [`super::Options::loose`], a file that may only be missing for this host
/// gives values that are not known.
pub(super) fn require_function(lua: &Lua, run: &Run) -> mlua::Result<Function> {
    let bases = Rc::clone(&run.bases);
    let loose = run.loose.then(|| Rc::clone(&run.unknown));
    let loaded: Rc<RefCell<HashMap<PathBuf, LuaValue>>> = Rc::default();
    let loading: Rc<RefCell<HashSet<PathBuf>>> = Rc::default();
    lua.create_function(move |lua, name: String| {
        let at = caller(lua);
        let base = bases.of(&at);
        let Some(path) = Project::required(base, &name).map_err(lua_error)? else {
            if let Some(unknown) = &loose
                && bases.puts_together(&at, &name)
            {
                unknown.set(true);
                return super::data::unknown(lua).map(LuaValue::Table);
            }
            let message = format!(
                "require({name:?}): no {name}.{EXTENSION} or {name}/init.{EXTENSION} in {}",
                base.display()
            );
            return Err(lua_error(Certain::about(&name, message)));
        };
        if let Some(value) = loaded.borrow().get(&path) {
            return Ok(value.clone());
        }
        let code = config::read_code(&path)
            .map_err(|e| lua_error(anyhow!("reading {}: {e:#}", path.display())))?;
        if !loading.borrow_mut().insert(path.clone()) {
            return Err(mlua::Error::runtime(format!(
                "require({name:?}) is circular: it is still loading"
            )));
        }
        bases.loaded.borrow_mut().insert(path.clone());
        let result = lua
            .load(code)
            .set_name(format!("@{}", bases.name(&path)))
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
