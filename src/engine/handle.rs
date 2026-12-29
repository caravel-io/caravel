//! The table a declaration returns, and its methods.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};

use super::lua_env::{not_yet, stand_ins, strict_handle};
use super::reactions::Method;
use super::run::{Run, at_suffix, caller, has_changed};
use super::{HANDLES, to_lua};
use crate::resource::{Instance, Kind, State};
use crate::state::Owed;

/// Build the Lua table returned for a declaration, including its methods.
pub(super) fn make_handle(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    kind: &Rc<Kind>,
    resource: Rc<dyn Instance>,
    state: &State,
    callbacks: Vec<Function>,
    given: Option<&Table>,
) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    for (key, value) in state {
        handle.raw_set(key.as_str(), to_lua(lua, value)?)?;
    }
    let name = resource.name();
    let handles = lua.named_registry_value::<Table>(HANDLES)?;
    let key = handles.raw_len() + 1;
    let callbacks: Rc<[Function]> = callbacks.into();
    let changed = Rc::new(Cell::new(has_changed(state)));
    let id = Owed::id(&kind.name, &resource.identity());
    for action in &kind.actions {
        let run_ref = Rc::clone(run);
        let kind_ref = Rc::clone(kind);
        let name_ref = action.clone();
        let resource = Rc::clone(&resource);
        let callbacks = Rc::clone(&callbacks);
        let changed = Rc::clone(&changed);
        // Extra arguments are ignored, so `svc:reload()` works like `svc.reload()`.
        let method = lua.create_function(move |lua, _: MultiValue| {
            perform(
                lua, &run_ref, &kind_ref, &*resource, &name_ref, key, &callbacks, &changed,
            )
        })?;
        let known = Method {
            kind: kind.name.clone(),
            resource: name.clone(),
            action: action.clone(),
        };
        run.borrow_mut().reactions.is_method(&method, known);
        handle.raw_set(action.as_str(), method)?;
    }
    let mut unread = stand_ins(&run.borrow(), kind, given)?;
    if run.borrow().ctx.check && run.borrow().purpose.looks() && has_changed(state) {
        unread = not_yet(kind, given)?;
    }
    debug_assert!(
        !run.borrow().purpose.looks()
            || run.borrow().ctx.check
            || kind
                .stand_ins()
                .keys()
                .all(|k| state.get(k).is_some_and(|v| !v.is_null())),
        "{} leaves out a property that it always has",
        kind.name
    );
    strict_handle(lua, &run.borrow(), &handle, kind, id, changed, unread)?;
    handles.raw_set(key, &handle)?;
    handle.set_readonly(true);
    Ok(handle)
}

/// Run one method call on a handle, as its own report entry.
#[allow(clippy::too_many_arguments)]
fn perform(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    kind: &Kind,
    resource: &dyn Instance,
    action: &str,
    key: usize,
    callbacks: &[Function],
    changed_before: &Cell<bool>,
) -> mlua::Result<()> {
    let at = caller(lua);
    let mut run = Run::begin(run)?;
    if !run.purpose.looks() {
        return Ok(());
    }
    let at = at.or_else(|| run.reactions.at());
    let state = match run.step(&kind.name, resource, Some(action), &at) {
        Ok(state) => state,
        Err(e) => {
            let label = run.last_label();
            let message = format!("{label} ({action}){}: {e:#}", at_suffix(&at));
            return Err(run.stop(message, false));
        }
    };
    let changed = has_changed(&state);
    if changed {
        let id = Owed::id(&kind.name, &resource.identity());
        run.react(&id, true, callbacks, &at);
    }
    let handle: Table = lua.named_registry_value::<Table>(HANDLES)?.raw_get(key)?;
    handle.set_readonly(false);
    for property in &kind.properties {
        // `changed` stays true if an earlier step changed it.
        if property != "changed" && !kind.actions.contains(property) {
            let value = match state.get(property) {
                Some(value) => to_lua(lua, value)?,
                None => LuaValue::Nil,
            };
            handle.raw_set(property.as_str(), value)?;
        }
    }
    handle.set_readonly(true);
    changed_before.set(changed_before.get() || changed);
    Ok(())
}
