//! What the engine does to parameters before a resource sees them: takes out `on_change`,
//! renders a `File`'s template, and turns on `sensitive` when a declaration holds a secret.

use std::fs;
use std::rc::Rc;

use anyhow::{Context as _, Result, anyhow, bail};
use mlua::{Function, Lua, Table, Value as LuaValue};

use super::{Kind, Run};
use crate::resource::Resource;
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
pub(super) fn render_template<R: Resource>(
    lua: &Lua,
    run: &mut Run,
    params: LuaValue,
) -> Result<LuaValue> {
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
    if !run.ctx.secret || !kind.sensitive {
        return Ok(params);
    }
    let copy = copy_table(lua, table)?;
    copy.raw_set("sensitive", true)?;
    Ok(LuaValue::Table(copy))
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
