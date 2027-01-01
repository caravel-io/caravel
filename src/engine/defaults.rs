//! What a resource is in Lua, such as `caravel.core.File`: a table that is called to declare one, and
//! has the function `with`, for a resource with defaults.

use std::rc::Rc;

use anyhow::{Result, bail};
use mlua::{Lua, Table, Value as LuaValue};
use serde_json::Value;

use super::lua_env::{lua_error, strict};
use super::params::copy_table;
use super::sealed;
use crate::resource::Kind;
use crate::schema::json_type;

/// Declares a resource with these parameters, and returns its handle.
type Declare = Rc<dyn Fn(&Lua, LuaValue) -> mlua::Result<Table>>;

/// The table for `kind`. `declare` is called as if it were the function in Lua, so that it can find
/// [the line that called it](super::run::caller).
pub(super) fn resource(
    lua: &Lua,
    kind: &Kind,
    declare: impl Fn(&Lua, LuaValue) -> mlua::Result<Table> + 'static,
) -> mlua::Result<Table> {
    let known = Known {
        name: kind.name.clone(),
        params: kind.params["properties"].clone(),
    };
    with_defaults(lua, Rc::new(known), Rc::new(declare), None)
}

struct Known {
    name: String,
    /// The schema of each parameter.
    params: Value,
}

fn with_defaults(
    lua: &Lua,
    known: Rc<Known>,
    declare: Declare,
    defaults: Option<Table>,
) -> mlua::Result<Table> {
    let resource = lua.create_table()?;
    let call = {
        let (declare, defaults) = (Rc::clone(&declare), defaults.clone());
        lua.create_function(move |lua, (_, params): (LuaValue, LuaValue)| {
            // As in `caravel.web.Site(data.site)`, where the data of this host has none.
            let params = match params {
                LuaValue::Nil => LuaValue::Table(lua.create_table()?),
                given => given,
            };
            declare(lua, merged(lua, defaults.as_ref(), params)?)
        })?
    };
    strict(lua, &resource, &known.name, vec![])?;
    if let Some(meta) = resource.metatable() {
        meta.raw_set("__call", call)?;
        let name = known.name.clone();
        let change = move |_: &Lua,
                           (_, key, _): (LuaValue, LuaValue, LuaValue)|
              -> mlua::Result<()> {
            let key = key.to_string().unwrap_or_default();
            Err(mlua::Error::runtime(format!(
                "{name} cannot be changed; for a default, use `local {} = {name}.with{{ {key} = ... }}`",
                name.rsplit('.').next().unwrap_or_default(),
            )))
        };
        meta.raw_set("__newindex", lua.create_function(change)?)?;
    }
    let with = lua.create_function(move |lua, (more, extra): (LuaValue, LuaValue)| {
        known.check(&more, &extra).map_err(lua_error)?;
        let more = merged(lua, defaults.as_ref(), more)?;
        // A copy, so that changing the table later changes nothing here.
        let more = more.as_table().map(|t| copy_table(lua, t)).transpose()?;
        with_defaults(lua, Rc::clone(&known), Rc::clone(&declare), more)
    })?;
    resource.raw_set("with", with)?;
    Ok(resource)
}

/// `params`, with the defaults for what is not in it. A table in it, such as `environment`, replaces
/// that of the defaults.
fn merged(lua: &Lua, defaults: Option<&Table>, params: LuaValue) -> mlua::Result<LuaValue> {
    let (Some(defaults), LuaValue::Table(own)) = (defaults, &params) else {
        return Ok(params);
    };
    let all = copy_table(lua, defaults)?;
    for pair in own.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        all.raw_set(key, value)?;
    }
    Ok(LuaValue::Table(all))
}

impl Known {
    /// Find mistakes in defaults where they are written, and not where they are first used. The rest is
    /// checked with each declaration, as only that is complete.
    fn check(&self, defaults: &LuaValue, extra: &LuaValue) -> Result<()> {
        let name = &self.name;
        let (LuaValue::Table(defaults), LuaValue::Nil) = (defaults, extra) else {
            bail!("write the defaults as in {name}.with{{ ... }}, with a dot");
        };
        sealed::refuse(&LuaValue::Table(defaults.clone()), "")?;
        for pair in defaults.pairs::<LuaValue, LuaValue>() {
            let (key, value) = pair?;
            let LuaValue::String(key) = key else {
                bail!("{name}.with takes names and values, as in {name}.with{{ name = value }}");
            };
            let key = key.to_str()?;
            let Some(schema) = self.params.get(&*key) else {
                let all = self.params.as_object().into_iter().flatten();
                let all: Vec<_> = all.map(|(name, _)| name.as_str()).collect();
                bail!("{name} has no '{key}'; it has {}", all.join(", "));
            };
            let wanted = match json_type(schema) {
                Some("string") if !value.is_string() => "a string",
                Some("boolean") if !value.is_boolean() => "true or false",
                Some("integer" | "number") if !value.is_number() && !value.is_integer() => {
                    "a number"
                }
                _ => continue,
            };
            let found = match &value {
                mlua::Value::Integer(_) => "number",
                other => other.type_name(),
            };
            bail!("{key} must be {wanted}, not a {found}");
        }
        Ok(())
    }
}
