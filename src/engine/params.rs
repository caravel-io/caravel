//! What the engine does to parameters before a resource sees them: takes out `on_change`,
//! renders a `File`'s template, and turns on `sensitive` when a declaration holds a secret.

use std::path::Path;
use std::rc::Rc;

use anyhow::{Context as _, Result, anyhow, bail};
use mlua::{Function, Lua, Table, Value as LuaValue};
use serde_json::Value;

use super::handle::is_handle;
use super::run::Run;
use crate::config;
use crate::report::Certain;
use crate::resource::Kind;
use crate::secrets::{ENCRYPTED_EXTENSION, Session};
use crate::template;

/// Whether any text in a declaration is, or comes from, a secret.
pub(super) fn holds_secret(secrets: &Session, value: &LuaValue, depth: usize) -> bool {
    match value {
        LuaValue::String(s) => s.to_str().is_ok_and(|s| secrets.contains_secret(&s)),
        LuaValue::Table(table) if depth < 32 => table
            .pairs::<LuaValue, LuaValue>()
            .flatten()
            .any(|(_, v)| holds_secret(secrets, &v, depth + 1)),
        _ => false,
    }
}

/// Parameters are copied before they are changed: the table can be the manifest's own, used
/// for several declarations.
pub(super) fn copy_table(lua: &Lua, table: &Table) -> mlua::Result<Table> {
    let copy = lua.create_table()?;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        copy.raw_set(key, value)?;
    }
    Ok(copy)
}

/// Turn a `File`'s `template` and `vars` into its `content`.
pub(super) fn render_template(
    lua: &Lua,
    run: &mut Run,
    kind: &Kind,
    params: LuaValue,
) -> Result<LuaValue> {
    let LuaValue::Table(table) = &params else {
        return Ok(params);
    };
    let template: LuaValue = table.raw_get("template")?;
    if kind.name != "File" || template.is_nil() {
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
    // One elsewhere on this machine may be made by an earlier step.
    let later = !run.purpose.looks() && Path::new(&name).is_absolute() && !path.exists();
    let text = match later {
        true => String::new(),
        false => config::read_code(&path)
            .with_context(|| format!("reading template {}", path.display()))?,
    };
    let facts: LuaValue = lua.globals().raw_get("facts")?;
    let content = template::render(lua, &name, &text, vars, &facts)?;

    let copy = copy_table(lua, table)?;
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
pub(super) fn protect(lua: &Lua, run: &mut Run, kind: &Kind, params: LuaValue) -> Result<LuaValue> {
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
    if run.ctx.secret && !kind.sensitive && kind.in_module() {
        bail!(
            "it holds a secret, but {} does not take `sensitive`, so it could show it",
            kind.name
        );
    }
    if !run.ctx.secret || !kind.sensitive {
        return Ok(params);
    }
    let copy = copy_table(lua, table)?;
    copy.raw_set("sensitive", true)?;
    Ok(LuaValue::Table(copy))
}

/// What is said about parameters with a mistake that may quote a secret.
pub(super) const HIDDEN: &str = "invalid parameters (details hidden because sensitive is set)";

/// Refuse names that the resource does not have. Deserialization would too, but this is a [`Certain`]
/// mistake, which others in the same declaration must not hide.
pub(super) fn check_names(kind: &Kind, params: &LuaValue) -> Result<()> {
    let Some(table) = params.as_table() else {
        return Ok(());
    };
    let known = kind.params["properties"].as_object();
    // The engine took that one out.
    let known = known
        .into_iter()
        .flat_map(|p| p.keys())
        .filter(|name| *name != "on_change");
    let known: Vec<&String> = known.collect();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let LuaValue::String(name) = pair?.0 else {
            continue;
        };
        let name = name.to_string_lossy();
        if known.contains(&&name) {
            continue;
        }
        if name == "sensitive" {
            return Err(Certain::about(&name, "it does not take `sensitive`".into()));
        }
        // The name could be a secret by mistake.
        if is_sensitive(params) {
            return Err(Certain::about(&name, HIDDEN.into()));
        }
        let known: Vec<_> = known.iter().map(|name| format!("`{name}`")).collect();
        let known = match &known[..] {
            [one] => one.clone(),
            [one, other] => format!("{one} or {other}"),
            all => format!("one of {}", all.join(", ")),
        };
        return Err(Certain::about(
            &name,
            format!("unknown field `{name}`, expected {known}"),
        ));
    }
    Ok(())
}

/// Whether a parameter takes a value of this JSON type, maybe among others.
fn takes(schema: &Value, kind: &str) -> bool {
    let types = match &schema["type"] {
        Value::Array(types) => types.iter().any(|t| t == kind),
        one => one == kind,
    };
    types || (schema["anyOf"].as_array().into_iter().flatten()).any(|one| takes(one, kind))
}

/// Refuse what is not a list where one is needed. A table with names would be read as an empty list, and
/// one with a `nil` in it could be cut short, which with `exact` would remove what is there.
pub(super) fn check_lists(kind: &Kind, params: &LuaValue) -> Result<()> {
    let (Some(table), Some(known)) = (params.as_table(), kind.params["properties"].as_object())
    else {
        return Ok(());
    };
    for (name, schema) in known.iter().filter(|(_, schema)| takes(schema, "array")) {
        let whole = match table.raw_get::<LuaValue>(name.as_str())? {
            LuaValue::Nil => true,
            LuaValue::String(_) if takes(schema, "string") => true,
            LuaValue::Table(list) => list.pairs::<LuaValue, LuaValue>().count() == list.raw_len(),
            _ => false,
        };
        if !whole {
            bail!(
                "{name} must be a list, as in {name} = {{ \"a\", \"b\" }}, without names or nil in it"
            );
        }
    }
    Ok(())
}

/// Separate `on_change` from the resource's own parameters.
pub(super) fn split_on_change(lua: &Lua, params: LuaValue) -> Result<(LuaValue, Vec<Function>)> {
    let LuaValue::Table(table) = &params else {
        return Ok((params, vec![]));
    };
    let value: LuaValue = table.raw_get("on_change")?;
    let wrong = || anyhow!("on_change takes a function such as svc.reload, or a list of them");
    let callbacks = match value {
        LuaValue::Nil => return Ok((params, vec![])),
        LuaValue::Function(f) => vec![f],
        LuaValue::Table(list) if !is_handle(&list) => {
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
    let copy = copy_table(lua, table)?;
    copy.raw_set("on_change", LuaValue::Nil)?;
    Ok((LuaValue::Table(copy), callbacks))
}

pub(super) fn is_sensitive(params: &LuaValue) -> bool {
    params
        .as_table()
        .and_then(|t| t.raw_get::<bool>("sensitive").ok())
        .unwrap_or(false)
}

/// Best-effort name for a declaration that could not be parsed.
pub(super) fn identity_of(params: &LuaValue) -> String {
    let Some(table) = params.as_table() else {
        return String::new();
    };
    let keys = ["name", "path", "command", "user"];
    let keys = match is_sensitive(params) {
        true => &keys[..2],
        false => &keys,
    };
    if let Some(name) = keys.iter().find_map(|k| table.raw_get::<String>(*k).ok()) {
        return name;
    }
    table
        .raw_get::<Vec<String>>("name")
        .map(|names| names.join(", "))
        .unwrap_or_default()
}
