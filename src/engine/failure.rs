//! Why a run failed, or a part of it, and how code gets to know.

use std::cell::Cell;
use std::rc::Rc;

use mlua::{Lua, Table, Value as LuaValue};

use super::Purpose;
use super::lua_env::{first_cause, is_certain, lua_error, place_of};
use super::run::Run;
use crate::report::Certain;
use crate::resource::UNKNOWN;
use crate::secrets::Session;

#[derive(Clone)]
pub(super) struct Failure {
    /// What `error` in the report says. Secrets are still in it.
    pub message: String,
    /// The resource that failed, such as `File /etc/motd`. `None` for a mistake in Lua.
    pub resource: Option<String>,
    /// Where in the code, such as `init.cvl:3`.
    pub at: Option<String>,
    /// Whether it was [`Certain`].
    pub certain: bool,
    /// Whether the code itself gave up, with `error` or `assert`, so that this is no mistake in it.
    pub deliberate: bool,
    /// Whether it may be there only because a check does not know all values.
    pub doubtful: bool,
    /// Whether it was printed already.
    pub shown: bool,
    /// Whether a secret was masked in it already, as it is from another part of the run that had its own secrets.
    pub secret: bool,
}

/// What could fail in a real run. Code has to be right for both, as `resource` can be `nil`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Possible {
    Resource,
    Code,
}

pub(super) const POSSIBLE: [Possible; 2] = [Possible::Resource, Possible::Code];

/// What a manifest is told about a failure before it.
#[derive(Clone)]
pub(super) enum Before {
    /// Nothing has failed.
    Nothing,
    /// Something could have, while nothing is looked at: one of [`POSSIBLE`].
    Something(Possible),
    Failed(Failure),
}

impl Before {
    pub fn to_lua(&self, lua: &Lua, run: &Run) -> mlua::Result<Option<Table>> {
        match self {
            Self::Nothing => Ok(None),
            Self::Something(what) => Failure::stand_in(lua, run, *what).map(Some),
            Self::Failed(failure) => failure.to_lua(lua, run).map(Some),
        }
    }
}

impl Failure {
    /// An error in Lua code that no resource has caused.
    pub fn in_code(run: &Run, error: &mlua::Error) -> Self {
        let certain = is_certain(error);
        let doubtful = run.purpose == Purpose::Check && run.unknown.get() && !certain;
        let mut message = first_cause(error);
        let at = place_of(&message).map(str::to_string);
        if doubtful {
            message += "; the code used a value that a check cannot know yet, which may be the only reason";
        }
        Self {
            message,
            resource: None,
            at,
            certain,
            deliberate: run.gave_up.get(),
            doubtful,
            shown: false,
            secret: false,
        }
    }

    /// A run that could not begin.
    pub fn at_start(error: &anyhow::Error) -> Self {
        Self {
            message: format!("{error:#}"),
            resource: None,
            at: None,
            certain: true,
            deliberate: false,
            doubtful: false,
            shown: false,
            secret: false,
        }
    }

    /// Without the secrets of a part of the run that is over, which nothing knows after it.
    pub fn masked(self, secrets: &Session) -> Self {
        let mask = |text: String| secrets.mask(&text);
        Self {
            secret: secrets.contains_secret(&self.message),
            message: mask(self.message),
            resource: self.resource.map(mask),
            at: self.at.map(mask),
            ..self
        }
    }

    /// What code gets to see. This is the only place that makes it. Secrets are masked as in the report, and a text
    /// that had one still counts as a secret.
    pub fn to_lua(&self, lua: &Lua, run: &Run) -> mlua::Result<Table> {
        let secrets = &run.ctx.secrets;
        let given = |text: &String| {
            let masked = secrets.mask(text);
            if self.secret || secrets.contains_secret(text) {
                secrets.counts_as_secret(&masked);
            }
            masked
        };
        let table = lua.create_table()?;
        table.raw_set("message", given(&self.message))?;
        table.raw_set("resource", self.resource.as_ref().map(given))?;
        table.raw_set("at", self.at.as_ref().map(given))?;
        finished(lua, table, None)
    }

    /// The same while nothing is looked at, so that nothing has failed.
    pub fn stand_in(lua: &Lua, run: &Run, what: Possible) -> mlua::Result<Table> {
        let table = lua.create_table()?;
        if what == Possible::Code {
            // Nothing is unknown here: these are the values that there can be.
            table.raw_set("message", UNKNOWN)?;
            return finished(lua, table, None);
        }
        finished(lua, table, Some(Rc::clone(&run.unknown)))
    }
}

const FIELDS: [&str; 3] = ["message", "resource", "at"];

/// Refuse other names, changes, and the table itself as text. With `unknown`, each field is a text that is not known.
fn finished(lua: &Lua, table: Table, unknown: Option<Rc<Cell<bool>>>) -> mlua::Result<Table> {
    let index = lua.create_function(move |lua, (_, key): (Table, String)| {
        if !FIELDS.contains(&key.as_str()) {
            let message = format!("failure has no '{key}'{}", super::similar(&key, &FIELDS));
            return Err(lua_error(Certain::about(&key, message)));
        }
        match &unknown {
            Some(unknown) => {
                unknown.set(true);
                Ok(LuaValue::String(lua.create_string(UNKNOWN)?))
            }
            None => Ok(LuaValue::Nil),
        }
    })?;
    let meta = lua.create_table()?;
    meta.raw_set("__index", index)?;
    // Read where text with a table in it is refused.
    meta.raw_set("__hint", "; use `failure.message`")?;
    table.set_metatable(Some(meta))?;
    table.set_readonly(true);
    Ok(table)
}
