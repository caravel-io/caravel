//! Running one declaration, such as `caravel.core.File{...}`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Result, anyhow, bail};
use mlua::{Function, Lua, Table, Value as LuaValue};
use serde_json::Value;

use super::Purpose;
use super::data::with_unread;
use super::defaults::resource;
use super::get;
use super::handle::{make_handle, refuse_handles};
use super::params::{
    HIDDEN, check_lists, check_names, copy_table, identity_of, is_sensitive, protect,
    render_template, split_on_change,
};
use super::run::{At, Run, at_suffix, caller, has_changed};
use super::sealed;
use crate::command;
use crate::config;
use crate::module::program::Unchecked;
use crate::report::Certain;
use crate::resource::purge::Keep;
use crate::resource::{Instance, Kind, Resource, State, UNKNOWN};
use crate::state::Owed;

/// Reads and validates the parameters of a declaration.
pub(super) type Parse = Box<dyn Fn(&Lua, &Run, LuaValue) -> Result<Rc<dyn Instance>>>;

pub(super) fn parse<R: Resource + 'static>(
    kind: &Kind,
    params: LuaValue,
) -> Result<Rc<dyn Instance>> {
    if let Some(table) = params.as_table() {
        if table.raw_len() > 0 {
            bail!("it takes named parameters, as in name = \"...\"");
        }
        R::check_params(table)?;
    }
    check_names(kind, &params)?;
    let sensitive = is_sensitive(&params);
    let mut at = serde_path_to_error::Track::new();
    let given = mlua::serde::Deserializer::new(params);
    let resource = R::deserialize(serde_path_to_error::Deserializer::new(given, &mut at));
    let resource = resource.map_err(|e| {
        // The message could quote a secret value.
        if sensitive {
            anyhow!(HIDDEN)
        } else {
            match e {
                mlua::Error::DeserializeError(message) => match at.path().to_string() {
                    path if path == "." => anyhow!(message),
                    path => anyhow!("{path}: {message}"),
                },
                other => anyhow!("{other}"),
            }
        }
    })?;
    resource.validate()?;
    Ok(Rc::new(resource))
}

/// Add a resource to `into`.
pub(super) fn register(
    lua: &Lua,
    into: &Table,
    run: &Rc<RefCell<Run>>,
    kind: Kind,
    parse: Parse,
) -> mlua::Result<()> {
    let shared = Rc::clone(run);
    let (kind, parse) = (Rc::new(kind), Rc::new(parse));
    // `Login` for `web.Login`.
    let name = kind.name.rsplit('.').next().unwrap_or_default().to_string();
    let (declaring, reading) = (Rc::clone(&kind), Rc::clone(&parse));
    let table = resource(lua, &declaring, move |lua, params| {
        let at = caller(lua);
        let mut run = Run::begin(&shared)?;
        let identity = identity_of(&params);
        let recorded = run.resources.len();
        let given = params.as_table().cloned();
        match declare(lua, &mut run, &kind, &parse, params, &at) {
            Ok((resource, state, callbacks)) => {
                let id = Owed::id(&kind.name, &resource.identity());
                run.react(&id, has_changed(&state), &callbacks, &at);
                drop(run);
                make_handle(
                    lua,
                    &shared,
                    &kind,
                    resource,
                    &state,
                    callbacks,
                    given.as_ref(),
                )
            }
            Err(e) => {
                // Rejected before it could be checked: it still needs an event.
                if run.resources.len() == recorded {
                    run.reject(&kind.name, identity, &at, &e);
                }
                // Not `identity`: a record hides the name of what turned out to be sensitive.
                let message = format!("{}{}: {e:#}", run.last_label(), at_suffix(&at));
                Err(run.stop(message, e.is::<Certain>()))
            }
        }
    })?;
    get::add(lua, &table, run, &declaring, reading)?;
    into.set(name, table)
}

type Declaration = (Rc<dyn Instance>, State, Vec<Function>);

/// Validate, check and (outside check mode) apply one declaration.
fn declare(
    lua: &Lua,
    run: &mut Run,
    kind: &Kind,
    parse: &Parse,
    params: LuaValue,
    at: &Option<At>,
) -> Result<Declaration> {
    if !params.is_table() {
        bail!("it takes a table, as in {}{{ ... }}", kind.name);
    }
    if let Some(table) = params.as_table() {
        refuse_handles(table)?;
        sealed::refuse(&params, "")?;
    }
    run.bases.refuse_in_data(at)?;
    let (params, unread) = match run.purpose.looks() {
        // In a check, an earlier step may not have made what this needs. In a real run, all is known.
        true if run.ctx.check => (params.clone(), is_unknown(&params, 0)),
        true => (params, false),
        false => with_unread(lua, params, 0)?,
    };
    let (params, callbacks) = split_on_change(lua, params)?;
    run.ctx.secret = false;
    run.ctx.base_dir = run.bases.of(at).to_path_buf();
    let reads = run.reactions.reads.take();
    let identity = identity_of(&params);
    let service = Owed::id(&kind.name, &identity);
    let params = match run.reactions.is_missed(&reads, &service) {
        true => catch_up(lua, params)?,
        false => params,
    };
    let elsewhere = run.loose && is_for_another_host(run, &params, at);
    // Nobody can tell what is wrong without a value that is not known.
    let unread =
        unread || elsewhere || (run.loose && run.unknown.get() && lacks_some(kind, &params));
    let prepare = || {
        let params = render_template(lua, run, kind, params)?;
        let params = protect(lua, run, kind, params)?;
        check_lists(kind, &params)?;
        parse(lua, run, params)
    };
    let resource = match prepare() {
        // Without the secret or the property in it, nobody can tell whether it is right, apart from the names.
        Err(e) if unread && !e.is::<Certain>() => Rc::new(Unchecked),
        resource => resource?,
    };
    if run.purpose != Purpose::Example && !elsewhere {
        find_sources(&*resource, &run.ctx.base_dir)?;
    }
    if command::interrupted() {
        bail!("interrupted");
    }
    let place = run.place(at);
    let keys = resource.keys();
    if let Some(start) = resource.exclusive() {
        let mut declared = run.declared.iter();
        let taken = declared.find(|((of, key), _)| {
            *of == kind.name && key.starts_with(&start) && !keys.contains(key)
        });
        if let Some(((_, key), first)) = taken {
            bail!(
                "{key} is declared{}, and exact would remove it; list it here instead",
                at_suffix(first)
            );
        }
    }
    for (i, key) in keys.iter().enumerate() {
        if keys[..i].contains(key) {
            // What follows a zero byte only tells keys apart, and may be a secret.
            let key = key.split('\0').next().unwrap_or_default();
            bail!("{key} is in the list twice");
        }
    }
    // Declaring a thing again is fine, as in a playbook: each does what it says, and the last one wins.
    for key in keys {
        let known = (kind.name.clone(), key);
        if !run.declared.contains_key(&known) {
            refuse_exclusive(run, kind, &known.1)?;
        }
        run.declared.insert(known, place.clone());
    }
    if let Some(start) = resource.exclusive() {
        run.exclusive
            .push((kind.name.clone(), start, place.clone()));
    }
    // A path with a part that is not known yet could be in any folder.
    let known = |path: &PathBuf| !path.to_string_lossy().contains(UNKNOWN);
    for path in resource.writes().into_iter().filter(known) {
        run.purges.write(path)?;
    }
    // A `nil` in a list is not in it, so nobody can tell then what was meant to be there.
    let all_known = |keep: &Keep| !run.missing.get() && keep.0.iter().all(known);
    if let Some((dir, stays)) = resource.purges(&run.ctx)?
        && known(&dir)
        && stays.keep.as_ref().is_none_or(all_known)
    {
        run.purges.purge(dir, stays, at_suffix(&place))?;
    }

    if !run.purpose.looks() {
        let state = State::from_iter([("changed".to_string(), Value::Bool(false))]);
        return Ok((resource, state, callbacks));
    }

    if unread {
        // One that could not be read has no name.
        let name = Some(resource.name()).filter(|name| !name.is_empty());
        let state = run.cannot_tell(&kind.name, name.unwrap_or(identity), &*resource, at);
        return Ok((resource, state, callbacks));
    }
    match run.step(kind, &*resource, None, at) {
        Ok(state) => {
            run.reactions.settle(&reads, &service);
            Ok((resource, state, callbacks))
        }
        Err(e) => {
            // Part of it may have changed, such as some files of a folder.
            let tried = run.resources.last().is_some_and(|r| !r.changes.is_empty());
            if tried && !callbacks.is_empty() {
                run.reactions
                    .owe(&Owed::id(&kind.name, &resource.identity()), at);
            }
            Err(e)
        }
    }
}

/// Whether a declaration has a part that a check cannot know; see [`super::handle::not_yet`].
pub(super) fn is_unknown(value: &LuaValue, depth: usize) -> bool {
    match value {
        LuaValue::String(text) => text.to_string_lossy().contains(UNKNOWN),
        LuaValue::Table(table) if depth < 32 => table
            .pairs::<LuaValue, LuaValue>()
            .flatten()
            .any(|(_, value)| is_unknown(&value, depth + 1)),
        _ => false,
    }
}

/// A run that stopped before this service had changed something that it looks at in `restart_if` or
/// `reload_if`. This one sees no change there, so say it for it.
fn catch_up(lua: &Lua, params: LuaValue) -> Result<LuaValue> {
    let LuaValue::Table(table) = &params else {
        return Ok(params);
    };
    for field in ["restart_if", "reload_if"] {
        let Ok(list) = table.raw_get::<Table>(field) else {
            continue;
        };
        let (copy, list) = (copy_table(lua, table)?, copy_table(lua, &list)?);
        list.raw_push(true)?;
        copy.raw_set(field, list)?;
        return Ok(LuaValue::Table(copy));
    }
    Ok(params)
}

/// Whether it takes a file from the project that is not there, under a name that the code puts together.
fn is_for_another_host(run: &Run, params: &LuaValue, at: &Option<At>) -> bool {
    let Some(table) = params.as_table() else {
        return false;
    };
    ["source", "template"].iter().any(|key| {
        let Ok(Some(name)) = table.raw_get::<Option<String>>(*key) else {
            return false;
        };
        let missing = matches!(run.ctx.base_dir.join(&name).try_exists(), Ok(false));
        missing && !name.contains("://") && run.bases.puts_together(at, &name)
    })
}

/// Whether a parameter that the resource needs is not there.
pub(super) fn lacks_some(kind: &Kind, params: &LuaValue) -> bool {
    let needed = kind.params["required"].as_array().into_iter().flatten();
    let mut needed = needed.filter_map(|name| name.as_str());
    let has = |name| {
        params
            .as_table()
            .is_some_and(|t| t.raw_get(name).is_ok_and(|v: LuaValue| !v.is_nil()))
    };
    needed.any(|name| !has(name))
}

/// An earlier step may still make what is elsewhere on this machine, but not what is in the project.
fn find_sources(resource: &dyn Instance, base: &Path) -> Result<()> {
    let sources = resource.sources().into_iter();
    let known = |s: &Path| !s.to_string_lossy().contains(UNKNOWN);
    for source in sources.filter(|s| known(s)) {
        if source.is_relative() && matches!(base.join(source).try_exists(), Ok(false)) {
            bail!("there is no {} in {}", source.display(), base.display());
        }
        config::check_safe(&base.join(source))?;
    }
    Ok(())
}

fn refuse_exclusive(run: &Run, kind: &Kind, key: &str) -> Result<()> {
    let mut all = run.exclusive.iter();
    match all.find(|(of, start, _)| *of == kind.name && key.starts_with(start)) {
        Some((_, start, at)) => bail!(
            "{} has an exact declaration{}; list everything there",
            start.trim_end_matches([':', ' ']),
            at_suffix(at)
        ),
        None => Ok(()),
    }
}
