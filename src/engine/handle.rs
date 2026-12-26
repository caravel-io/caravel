//! The table a declaration returns, and its methods.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};

use super::lua_env::strict;
use super::output::print_resource;
use super::{HANDLES, Kind, Method, NESTED, Run, at_suffix, caller, new_record, to_lua};
use crate::report::Status;
use crate::resource::{Resource, State};

/// Build the Lua table returned for a declaration, including its methods.
pub(super) fn make_handle<R: Resource + 'static>(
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
pub(super) fn perform<R: Resource>(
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
