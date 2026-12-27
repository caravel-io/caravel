//! What manifests find in Lua: `facts`, `require`, `print` and secrets.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, anyhow};
use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};
use serde_json::{Map, Value};

use super::module::Bases;
use super::run::{Run, caller};
use super::to_lua;
use crate::docs;
use crate::project::{EXTENSION, Project};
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
    let table = facts_table(lua, "facts", &facts, &docs::fact_maps())?;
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

/// Read a file made with `caravel facts --output json`.
pub(super) fn read_facts(path: &Path) -> Result<(fact_rs::Collected, Value)> {
    let context = || {
        format!(
            "reading {}; make it with `caravel facts --output json`",
            path.display()
        )
    };
    let text = fs::read_to_string(path).with_context(context)?;
    let saved: Value = serde_json::from_str(&text).with_context(context)?;
    let mut collected = fact_rs::Collected::default();
    collected.facts = serde_json::from_value(without_nulls(&saved)).with_context(context)?;
    Ok((collected, saved))
}

/// `value` without its empty entries. A fact that is never empty now may be so in a file from
/// an older version.
fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Object(map) => map
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), without_nulls(v)))
            .collect::<Map<_, _>>()
            .into(),
        other => other.clone(),
    }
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
    mlua::Error::runtime(format!("{error:#}"))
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
    // Luau starts its own messages with the line, but not those that come from Caravel.
    let line = (trace.lines().map(str::trim)).find(|l| l.contains(&format!(".{EXTENSION}:")));
    let place = line.and_then(|l| l.split(": ").next());
    match place.filter(|_| !message.contains(&format!(".{EXTENSION}:"))) {
        Some(place) => format!("{place}: {message}"),
        None => message,
    }
}

/// `caravel.secret` decrypts a value from the file that calls it. `caravel.encrypt` only
/// marks a value for `caravel secrets encrypt`, so running one is a mistake.
pub(super) fn add_secret_functions(
    lua: &Lua,
    caravel: &Table,
    run: &Rc<RefCell<Run>>,
) -> mlua::Result<()> {
    let session = Rc::clone(&run.borrow().ctx.secrets);
    let validate_only = run.borrow().validate_only;
    caravel.set(
        "secret",
        lua.create_function(move |lua, value: String| {
            if validate_only {
                return Ok(MASK.to_string());
            }
            let at = caller(lua)
                .ok_or_else(|| mlua::Error::runtime("caravel.secret was not called from a file"))?;
            session.value(&at.file, &value).map_err(lua_error)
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
/// hand every caller the value it returned.
pub(super) fn require_function(lua: &Lua, bases: &Rc<Bases>) -> mlua::Result<Function> {
    let bases = Rc::clone(bases);
    let loaded: Rc<RefCell<HashMap<PathBuf, LuaValue>>> = Rc::default();
    let loading: Rc<RefCell<HashSet<PathBuf>>> = Rc::default();
    lua.create_function(move |lua, name: String| {
        let at = caller(lua);
        let path = Project::required(bases.of(&at), &name).map_err(lua_error)?;
        if let Some(value) = loaded.borrow().get(&path) {
            return Ok(value.clone());
        }
        let code = fs::read_to_string(&path)
            .map_err(|e| lua_error(anyhow!("reading {}: {e}", path.display())))?;
        if !loading.borrow_mut().insert(path.clone()) {
            return Err(mlua::Error::runtime(format!(
                "require({name:?}) is circular: it is still loading"
            )));
        }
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
