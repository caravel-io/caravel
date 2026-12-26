//! Running one declaration, such as `caravel.core.File{...}`.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use mlua::{Function, Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::Value;

use super::handle::make_handle;
use super::output::print_resource;
use super::params::{identity_of, is_sensitive, protect, render_template, split_on_change};
use super::{At, Kind, NESTED, Run, at_suffix, caller, new_record};
use crate::command;
use crate::report::{ResourceReport, Status};
use crate::resource::{Context, Resource, State};

pub(super) fn register<R: Resource + 'static>(
    lua: &Lua,
    core: &Table,
    run: &Rc<RefCell<Run>>,
) -> mlua::Result<()> {
    let shared = Rc::clone(run);
    let kind = Rc::new(Kind::of::<R>());
    let function = lua.create_function(move |lua, params: LuaValue| {
        let at = caller(lua);
        let Ok(mut run) = shared.try_borrow_mut() else {
            return Err(mlua::Error::runtime(NESTED));
        };
        if let Some(failure) = &run.failure {
            return Err(mlua::Error::runtime(format!(
                "not running: an earlier resource failed ({failure})"
            )));
        }
        let identity = identity_of(&params);
        let recorded = run.resources.len();
        match declare::<R>(lua, &mut run, &kind, params, &at) {
            Ok((resource, state, callbacks)) => {
                // Validation runs every callback, so that examples in them are checked.
                if run.validate_only || state.get("changed") == Some(&Value::Bool(true)) {
                    run.enqueue(callbacks.iter().cloned(), &at);
                }
                drop(run);
                make_handle(lua, &shared, &kind, Rc::new(resource), &state, callbacks)
            }
            Err(e) => {
                let message = format!("{}{}: {e:#}", R::TYPE, at_suffix(&at));
                // Rejected before it could be checked: it still needs an event.
                if run.resources.len() == recorded {
                    let mut record = new_record(R::TYPE, identity, &at);
                    record.status = Status::Failed;
                    record.error = Some(format!("{e:#}"));
                    run.resources.push(record);
                }
                run.failure = Some(message.clone());
                Err(mlua::Error::runtime(message))
            }
        }
    })?;
    core.set(R::TYPE, function)
}

/// Validate, check and (outside check mode) apply one declaration.
pub(super) fn declare<R: Resource>(
    lua: &Lua,
    run: &mut Run,
    kind: &Kind,
    params: LuaValue,
    at: &Option<At>,
) -> Result<(R, State, Vec<Function>)> {
    let (params, callbacks) = split_on_change(lua, params)?;
    run.ctx.secret = false;
    let params = render_template::<R>(lua, run, params)?;
    let params = protect(lua, run, kind, params)?;
    if let Some(table) = params.as_table() {
        R::check_params(table)?;
    }
    let sensitive = is_sensitive(&params);
    let resource: R = lua.from_value(params).map_err(|e| {
        // The message could quote a secret value.
        if sensitive {
            anyhow!("invalid parameters (details hidden because sensitive is set)")
        } else {
            anyhow!("invalid parameters: {e}")
        }
    })?;
    resource.validate()?;
    if command::interrupted() {
        bail!("interrupted");
    }
    if let Some(start) = resource.exclusive() {
        let mut declared = run.declared.iter();
        let taken = declared.find(|((kind, key), _)| *kind == R::TYPE && key.starts_with(&start));
        if let Some(((_, key), first)) = taken {
            bail!(
                "{key} is declared{}, and exact would remove it; list it here instead",
                at_suffix(first)
            );
        }
        refuse_exclusive::<R>(run, &start)?;
    }
    for key in resource.keys() {
        refuse_exclusive::<R>(run, &key)?;
        if let Some(first) = run.declared.insert((R::TYPE, key.clone()), at.clone()) {
            bail!("{key} is already declared{}", at_suffix(&first));
        }
    }
    if let Some(start) = resource.exclusive() {
        run.exclusive.push((R::TYPE, start, at.clone()));
    }
    if let Some((dir, source)) = resource.purges(&run.ctx) {
        run.purged.push((dir, source, at.clone()));
    }
    refuse_purged(run)?;

    if run.validate_only {
        let state = State::from_iter([("changed".to_string(), Value::Bool(false))]);
        return Ok((resource, state, callbacks));
    }

    let started = Instant::now();
    let mut record = new_record(R::TYPE, resource.name(), at);

    let result = converge(&resource, &run.ctx, &mut record);
    run.ctx.pending |= record.status == Status::WouldChange;
    record.duration_ms = started.elapsed().as_millis() as u64;
    if let Err(e) = &result {
        record.status = Status::Failed;
        record.error = Some(format!("{e:#}"));
    }
    print_resource(&run.ctx.secrets, &record);
    run.resources.push(record);
    result.map(|state| (resource, state, callbacks))
}

pub(super) fn refuse_exclusive<R: Resource>(run: &Run, key: &str) -> Result<()> {
    let mut all = run.exclusive.iter();
    match all.find(|(kind, start, _)| *kind == R::TYPE && key.starts_with(start)) {
        Some((_, start, at)) => bail!(
            "{} has an exact declaration{}; list everything there",
            start.trim_end_matches([':', ' ']),
            at_suffix(at)
        ),
        None => Ok(()),
    }
}

/// A purge would delete a file declared on its own, which would then come back on every run.
pub(super) fn refuse_purged(run: &Run) -> Result<()> {
    for (dir, source, at) in &run.purged {
        for (kind, key) in run.declared.keys() {
            if *kind != "File" {
                continue;
            }
            let Ok(inside) = Path::new(key).strip_prefix(dir) else {
                continue;
            };
            if !inside.as_os_str().is_empty() && fs::symlink_metadata(source.join(inside)).is_err()
            {
                bail!(
                    "{key} is declared, but {} is purged{} and its source does not have that \
                     file; add it there, or do not purge",
                    dir.display(),
                    at_suffix(at)
                );
            }
        }
    }
    Ok(())
}

pub(super) fn converge<R: Resource>(
    resource: &R,
    ctx: &Context,
    record: &mut ResourceReport,
) -> Result<State> {
    record.changes = resource.check(ctx)?;
    let mut extra = State::new();
    if !record.changes.is_empty() {
        if ctx.check {
            record.status = Status::WouldChange;
        } else {
            extra = resource.apply(ctx, &record.changes)?;
            record.status = Status::Changed;
        }
    }
    let mut handle = resource.state()?;
    handle.extend(extra);
    handle.insert("changed".into(), (!record.changes.is_empty()).into());
    Ok(handle)
}
