//! The table a declaration returns, and its methods. It holds only what the run did, such as what a command printed. All
//! other properties are read when the code asks for them, so that they are right also after something else changed them,
//! and cost nothing if nobody asks.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use anyhow::{Result, bail};
use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};
use serde_json::Value;

use super::lua_env::{StandIns, not_yet, stand_ins, strict_handle};
use super::reactions::Method;
use super::run::{Pending, Run, at_suffix, caller, has_changed};
use super::{HANDLES, to_lua};
use crate::output;
use crate::report::Change;
use crate::resource::{Instance, Kind, State};
use crate::secrets::Session;
use crate::state::Owed;

/// Finds the properties of a handle when the code asks for them.
pub(super) struct Reader {
    kind: Rc<Kind>,
    resource: Rc<dyn Instance>,
    secrets: Rc<Session>,
    check: bool,
    /// The number of its entry in the report, if it was declared.
    step: Option<usize>,
    /// In check mode, what would change.
    changes: RefCell<Vec<Change>>,
    pending: Rc<RefCell<Vec<Pending>>>,
    /// What it reads as if it is not known.
    unknown: StandIns,
    /// The properties of which the user knows why they have no value.
    warned: RefCell<HashSet<String>>,
}

/// What came of looking for a property.
pub(super) enum Found {
    Value(Value),
    /// In check mode, only a real run can tell. What it reads as instead.
    Unknown(Option<Value>),
}

impl Reader {
    /// `step` is its entry in the report, and `changes` what that would change.
    fn new(
        run: &Run,
        kind: &Rc<Kind>,
        resource: &Rc<dyn Instance>,
        step: Option<usize>,
        changes: Vec<Change>,
        given: Option<&Table>,
    ) -> mlua::Result<Rc<Self>> {
        Ok(Rc::new(Self {
            kind: Rc::clone(kind),
            resource: Rc::clone(resource),
            secrets: Rc::clone(&run.ctx.secrets),
            check: run.ctx.check,
            step,
            changes: RefCell::new(changes),
            pending: Rc::clone(&run.pending),
            unknown: not_yet(kind, given)?,
            warned: RefCell::default(),
        }))
    }

    pub fn read(&self, property: &str) -> Result<Found> {
        let not_known = || Ok(Found::Unknown(self.unknown.get(property).cloned()));
        if self.is_open(property) {
            return not_known();
        }
        // Those that are there are in the handle itself.
        let value = match self.kind.kept.iter().any(|kept| kept == property) {
            true => Value::Null,
            false => self.look(property)?,
        };
        match value.is_null() && !self.changes.borrow().is_empty() {
            true => not_known(),
            false => Ok(Found::Value(value)),
        }
    }

    /// Whether a real run would have changed the property by now.
    fn is_open(&self, property: &str) -> bool {
        let names = self.kind.named_by.iter().any(|name| name == property);
        if !self.check || names || property == "path" {
            return false;
        }
        let touches = |change: &Change| {
            // What it is as a whole, such as whether a service runs, says too much about the rest.
            ["unknown", "ensure"].contains(&&*change.property)
                || change.property == property
                || self.resource.follow(change).contains(&property)
        };
        let concerns = |p: &Pending| p.concerns(self.step, &self.kind, &*self.resource);
        self.changes.borrow().iter().any(touches) || self.pending.borrow().iter().any(concerns)
    }

    fn look(&self, property: &str) -> Result<Value> {
        if !self.kind.asked.iter().any(|asked| asked == property) {
            let mut state = self.resource.state()?;
            return Ok(state.remove(property).unwrap_or_default());
        }
        let warn = |why: String| {
            if self.warned.borrow_mut().insert(property.to_string()) {
                complain!("{} {}", output::warning(), self.secrets.mask(&why));
            }
        };
        self.resource.read(property, &warn)
    }
}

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
    for (key, value) in state.iter().filter(|(key, _)| kind.kept.contains(key)) {
        handle.raw_set(key.as_str(), to_lua(lua, value)?)?;
    }
    let looks = run.borrow().purpose.looks();
    let reader = looks.then(|| -> mlua::Result<_> {
        let run = run.borrow();
        let step = run.resources.len().checked_sub(1);
        Reader::new(&run, kind, &resource, step, run.would_change(), given)
    });
    let reader = reader.transpose()?;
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
        let reader = reader.clone();
        // Extra arguments are ignored, so `svc:reload()` works like `svc.reload()`.
        let method = lua.create_function(move |lua, _: MultiValue| {
            let reader = reader.as_deref();
            perform(
                lua, &run_ref, &kind_ref, &*resource, &name_ref, key, &callbacks, &changed, reader,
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
    let unread = stand_ins(&run.borrow(), kind, given)?;
    let own = Some((id, changed));
    strict_handle(lua, &run.borrow(), &handle, kind, own, unread, reader)?;
    if let Some(meta) = handle.metatable() {
        meta.raw_set(MARK, true)?;
    }
    handles.raw_set(key, &handle)?;
    handle.set_readonly(true);
    Ok(handle)
}

/// The table that `get` returns. It has no methods and no `changed`, as nothing is managed.
pub(super) fn watch(
    lua: &Lua,
    run: &Run,
    kind: &Rc<Kind>,
    resource: Rc<dyn Instance>,
    there: bool,
    given: Option<&Table>,
) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    let missing = || Change::new("unknown", Value::Null, Value::Null);
    let changes = (!there).then(missing).into_iter().collect();
    let reader = (run.purpose.looks())
        .then(|| Reader::new(run, kind, &resource, None, changes, given))
        .transpose()?;
    let unread = stand_ins(run, kind, given)?;
    strict_handle(lua, run, &handle, kind, None, unread, reader)?;
    if let Some(meta) = handle.metatable() {
        meta.raw_set(MARK, true)?;
    }
    handle.set_readonly(true);
    Ok(handle)
}

/// In the metatable of a handle.
const MARK: &str = "__handle";

/// Whether a table is a handle. It looks empty to whoever goes through it, so it must not be taken for a list.
pub(super) fn is_handle(table: &Table) -> bool {
    let meta = table.metatable();
    meta.is_some_and(|meta| meta.raw_get(MARK).unwrap_or(false))
}

/// Refuse a handle as the value of a parameter. Its `on_change` has an error of its own.
pub(super) fn refuse_handles(params: &Table) -> Result<()> {
    for pair in params.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        let key = key.to_string()?;
        if key != "on_change" && value.as_table().is_some_and(is_handle) {
            bail!("{key} is what a declaration returned; say which property, such as `.path`");
        }
    }
    Ok(())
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
    reader: Option<&Reader>,
) -> mlua::Result<()> {
    let at = caller(lua);
    let mut run = Run::begin(run)?;
    let Some(reader) = reader else {
        return Ok(());
    };
    let at = at.or_else(|| run.reactions.at());
    let state = match run.step(kind, resource, Some(action), &at) {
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
        if run.ctx.check {
            // What a restart or a command leaves behind is not known.
            let done = Change::new("unknown", Value::Null, Value::Null);
            reader.changes.borrow_mut().push(done);
        }
    }
    let handle: Table = lua.named_registry_value::<Table>(HANDLES)?.raw_get(key)?;
    handle.set_readonly(false);
    for property in &kind.kept {
        let value = match state.get(property) {
            Some(value) => to_lua(lua, value)?,
            None => LuaValue::Nil,
        };
        handle.raw_set(property.as_str(), value)?;
    }
    handle.set_readonly(true);
    changed_before.set(changed_before.get() || changed);
    Ok(())
}
