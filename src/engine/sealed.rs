//! Secrets in Lua before `unseal()`: what `caravel.secret` returns in a data file.
//!
//! Whoever may not read a secret can still use the other values of the file. A sealed one only holds the encrypted text, and using
//! it is an error that says what to do. Lua does not ask the object in two cases: `if secret then` is true, and `secret == "x"` is false.
//! So those with a name are hidden, and already reading one is an error.

use std::collections::HashSet;
use std::rc::Rc;

use anyhow::Result;
use mlua::{
    FromLua as _, Function, Lua, LuaString, MetaMethod, MultiValue, Table, UserData,
    UserDataMethods, Value as LuaValue,
};

use super::data::MAX_DEPTH;
use super::lua_env::lua_error;
use crate::report::Certain;
use crate::secrets::{MASK, Session};
use crate::template::ordered_pairs;

/// Opens the secrets in a data file. No value in one can have this name.
const UNSEAL: &str = "unseal";

/// In the metatable of what has `unseal()`: the secrets in it that have a name. [`crate::template`] goes through them too.
const HIDDEN: &str = "__sealed";

pub(super) struct Sealed {
    /// Without it, as in `caravel lint`, secrets are not read.
    pub session: Option<Rc<Session>>,
    pub file: String,
    pub value: String,
}

impl Sealed {
    fn open(&self) -> mlua::Result<String> {
        match &self.session {
            Some(session) => session.value(&self.file, &self.value).map_err(lua_error),
            None => Ok(MASK.to_string()),
        }
    }

    fn error(&self, what: &str) -> anyhow::Error {
        let file = &self.file;
        Certain(format!(
            "{what} is a secret of {file} that was not opened; call `{UNSEAL}()` on what `require` returned"
        ))
        .into()
    }
}

impl UserData for Sealed {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        // For the messages of Luau's own functions, such as `string.upper`.
        fields.add_meta_field(MetaMethod::Type, "secret that was not opened with unseal()");
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        use MetaMethod as M;
        // For a file that is nothing but one secret, and for code in the data file itself.
        methods.add_meta_method(M::Index, |lua, this, key: LuaValue| {
            if key.as_string().is_none_or(|key| key != UNSEAL) {
                return Err(lua_error(this.error("this")));
            }
            let plain = this.open()?;
            lua.create_function(move |_, _: MultiValue| Ok(plain.clone()))
        });
        for way in [
            M::ToString,
            M::Concat,
            M::Len,
            M::Call,
            M::Iter,
            M::NewIndex,
            M::Eq,
            M::Lt,
            M::Le,
            M::Unm,
            M::Add,
            M::Sub,
            M::Mul,
            M::Div,
            M::IDiv,
            M::Mod,
            M::Pow,
        ] {
            methods.add_meta_function(way, |_, given: MultiValue| -> mlua::Result<LuaValue> {
                given
                    .iter()
                    .try_for_each(|value| refuse_one(value, "this"))?;
                Ok(LuaValue::Nil)
            });
        }
    }
}

/// As [`refuse`], for a value that is no table.
pub(super) fn refuse_one(value: &LuaValue, what: &str) -> mlua::Result<()> {
    let sealed = (value.as_userdata()).and_then(|data| data.borrow::<Sealed>().ok());
    sealed.map_or(Ok(()), |sealed| Err(lua_error(sealed.error(what))))
}

/// An error if `value` is a sealed secret, or a table with one in it, which the message names.
pub(super) fn refuse(value: &LuaValue, name: &str) -> Result<()> {
    fn look(value: &LuaValue, name: &str, depth: usize) -> Result<()> {
        if let Some(data) = value.as_userdata()
            && let Ok(sealed) = data.borrow::<Sealed>()
        {
            let what = if name.is_empty() { "this" } else { name };
            return Err(sealed.error(what));
        }
        let Some(table) = value.as_table().filter(|_| depth < MAX_DEPTH) else {
            return Ok(());
        };
        for (key, value) in entries(table)? {
            let inner = match &key {
                LuaValue::String(key) if name.is_empty() => key.to_string_lossy(),
                LuaValue::String(key) => format!("{name}.{}", key.to_string_lossy()),
                _ => name.to_string(),
            };
            look(&value, &inner, depth + 1)?;
        }
        Ok(())
    }
    look(value, name, 0)
}

/// A text that a function was given.
pub(super) fn text(lua: &Lua, value: LuaValue) -> mlua::Result<LuaString> {
    refuse_one(&value, "this")?;
    LuaString::from_lua(value, lua)
}

/// Everything in a table, with the secrets that are hidden.
pub(super) fn entries(table: &Table) -> mlua::Result<Vec<(LuaValue, LuaValue)>> {
    let mut all = table.pairs().collect::<mlua::Result<Vec<_>>>()?;
    if let Some(hidden) = hidden(table) {
        for pair in hidden.pairs::<LuaValue, LuaValue>() {
            let (key, value) = pair?;
            // One that was opened, or set by the code, is in the table itself.
            if table.raw_get::<LuaValue>(key.clone())?.is_nil() {
                all.push((key, value));
            }
        }
    }
    Ok(all)
}

fn hidden(table: &Table) -> Option<Table> {
    table.metatable()?.raw_get(HIDDEN).ok()
}

/// Whether this is from a data file, or `caravel.merge`, and no more than a table for everyone else.
pub(crate) fn is_from_data(table: &Table) -> bool {
    hidden(table).is_some()
}

/// Give `table` the function `unseal`, which opens all secrets in it and returns it. `pairs` does not show it.
///
/// Secrets with a name are moved to its metatable. Lua asks for what a table does not have, so reading one is an error, and
/// `if data.password then` is too. Those in a list stay where they are, as it would be shorter without them.
pub(super) fn add_unseal(lua: &Lua, table: &Table) -> mlua::Result<()> {
    hide(lua, table, true, &mut HashSet::new())
}

fn hide(lua: &Lua, table: &Table, always: bool, seen: &mut HashSet<usize>) -> mlua::Result<()> {
    let known = table.metatable().is_some() || table.is_readonly();
    if known || !seen.insert(table.to_pointer() as usize) {
        return Ok(());
    }
    let secrets = lua.create_table()?;
    for (key, value) in entries(table)? {
        if let Some(inner) = value.as_table() {
            hide(lua, inner, false, seen)?;
        } else if key.is_string() && value.as_userdata().is_some_and(|data| data.is::<Sealed>()) {
            table.raw_set(&key, LuaValue::Nil)?;
            secrets.raw_set(key, value)?;
        }
    }
    if !always && secrets.is_empty() {
        return Ok(());
    }
    let meta = lua.create_table()?;
    meta.raw_set(HIDDEN, secrets)?;
    meta.raw_set("__index", lua.create_function(missing)?)?;
    meta.raw_set("__iter", ordered_pairs(lua)?)?;
    table.set_metatable(Some(meta))
}

/// What a table has for a name that is not in it. A copy from `table.clone` has the same metatable, so this asks the table itself.
fn missing(lua: &Lua, (table, key): (Table, LuaValue)) -> mlua::Result<Option<Function>> {
    let Some(name) = key.as_string().map(LuaString::to_string_lossy) else {
        return Ok(None);
    };
    if let Some(hidden) = hidden(&table) {
        refuse_one(&hidden.raw_get(key)?, &name)?;
    }
    if name != UNSEAL {
        return Ok(None);
    }
    let unseal = lua.create_function(move |_, _: MultiValue| {
        open_all(&table, &mut HashSet::new())?;
        Ok(table.clone())
    })?;
    Ok(Some(unseal))
}

/// What a data file returned, for whoever required it.
pub(super) fn from_data(lua: &Lua, value: &LuaValue, file: &str) -> mlua::Result<()> {
    let Some(table) = value.as_table() else {
        return Ok(());
    };
    if !table.raw_get::<LuaValue>(UNSEAL)?.is_nil() {
        return Err(lua_error(
            Certain(format!(
                "{file} has a value called `{UNSEAL}`, which is the function that opens its secrets; give it another name"
            ))
            .into(),
        ));
    }
    add_unseal(lua, table)
}

fn open_all(table: &Table, seen: &mut HashSet<usize>) -> mlua::Result<()> {
    if !seen.insert(table.to_pointer() as usize) {
        return Ok(());
    }
    let mut opened = vec![];
    for (key, value) in entries(table)? {
        if let Some(inner) = value.as_table() {
            open_all(inner, seen)?;
        } else if let Some(data) = value.as_userdata()
            && let Ok(sealed) = data.borrow::<Sealed>()
        {
            opened.push((key, sealed.open()?));
        }
    }
    for (key, plain) in opened {
        table.raw_set(key, plain)?;
    }
    Ok(())
}
