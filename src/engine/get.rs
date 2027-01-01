//! `get`, as in `caravel.core.File.get{ path = "/etc/hosts" }`: read something without managing it.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{Result, bail};
use mlua::{Lua, Table, Value as LuaValue};

use super::data::with_unread;
use super::declare::{Parse, is_unknown, lacks_some};
use super::handle::{refuse_handles, watch};
use super::lua_env::lua_error;
use super::params::{check_lists, copy_table};
use super::run::{At, Run, caller};
use super::sealed;
use super::to_lua;
use crate::module::program::Unchecked;
use crate::report::Certain;
use crate::resource::{Instance, Kind};

/// Give a resource its `get`, if there is something to read.
pub(super) fn add(
    lua: &Lua,
    into: &Table,
    run: &Rc<RefCell<Run>>,
    kind: &Rc<Kind>,
    parse: Rc<Parse>,
) -> mlua::Result<()> {
    if kind.get.is_none() {
        return Ok(());
    }
    let (shared, kind) = (Rc::clone(run), Rc::clone(kind));
    let get = lua.create_function(move |lua, (params, extra): (LuaValue, LuaValue)| {
        let at = caller(lua);
        let mut run = Run::begin(&shared)?;
        let given = params.as_table().cloned();
        let found = find(lua, &mut run, &kind, &parse, params, &extra, &at);
        let (resource, there) =
            found.map_err(|e| lua_error(e.context(format!("{}.get", kind.name))))?;
        watch(lua, &run, &kind, resource, there, given.as_ref())
    })?;
    into.raw_set("get", get)
}

/// The resource that the parameters name, and whether it is there. In a check, one that is missing may only be so
/// because nothing was changed.
fn find(
    lua: &Lua,
    run: &mut Run,
    kind: &Kind,
    parse: &Parse,
    params: LuaValue,
    extra: &LuaValue,
    at: &Option<At>,
) -> Result<(Rc<dyn Instance>, bool)> {
    let (LuaValue::Table(given), LuaValue::Nil) = (&params, extra) else {
        bail!("write it as {}.get{{ ... }}, with a dot", kind.name);
    };
    refuse_handles(given)?;
    sealed::refuse(&params, "")?;
    let params = copy_table(lua, given)?;
    for pair in given.pairs::<LuaValue, LuaValue>() {
        let name = pair?.0.to_string()?;
        if !kind.named_by.contains(&name) {
            let all = kind.named_by.join(" and ");
            let message = format!("it only reads, so it takes {all}, and no '{name}'");
            return Err(Certain(message).into());
        }
    }
    for (name, value) in kind
        .get
        .iter()
        .filter_map(|more| more.as_object())
        .flatten()
    {
        params.raw_set(name.as_str(), to_lua(lua, value)?)?;
    }
    run.ctx.base_dir = run.bases.of(at).to_path_buf();
    let params = LuaValue::Table(params);
    if run.ctx.check && is_unknown(&params, 0) {
        // Only a real run can tell what this is about.
        return Ok((Rc::new(Unchecked), false));
    }
    let (params, unread) = match run.purpose.looks() {
        true => (params, false),
        false => with_unread(lua, params, 0)?,
    };
    // The name may be missing only because it is a property that is not known yet.
    let unread = unread || (!run.purpose.looks() && run.unknown.get() && lacks_some(kind, &params));
    check_lists(kind, &params)?;
    let resource = match parse(lua, run, params) {
        Err(e) if unread && !e.is::<Certain>() => Rc::new(Unchecked),
        resource => resource?,
    };
    if !run.purpose.looks() {
        return Ok((resource, true));
    }
    let there = run.ctx.need(resource.exists())?.unwrap_or(false);
    if !there && !run.ctx.check {
        bail!("{} does not exist", resource.name());
    }
    Ok((resource, there))
}
