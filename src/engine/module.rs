//! Resources that a module defines in Luau, by declaring others.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};

use super::lua_env::{first_cause, strict};
use super::output::brief;
use super::params::{identity_of, split_on_change};
use super::run::{At, Run, Within, at_suffix, caller};
use crate::module::{LuauResource, Module};
use crate::project::Project;
use crate::state::Owed;

/// Where relative paths start, which depends on the file they are in: the project's base, or
/// that of the module the file belongs to.
pub(super) struct Bases {
    project: PathBuf,
    /// Names of files in each module start with the first. Longest first.
    modules: Vec<(String, PathBuf)>,
}

impl Bases {
    pub(super) fn new(project: &Project, modules: &[Module]) -> Self {
        let name = |m: &Module| m.label().unwrap_or_else(|| project.relative(&m.base));
        let mut modules: Vec<(String, PathBuf)> = (modules.iter())
            .filter(|m| m.base != project.base)
            .map(|m| (name(m) + "/", m.base.clone()))
            .collect();
        modules.sort_by_key(|(start, _)| std::cmp::Reverse(start.len()));
        Self {
            project: project.base.clone(),
            modules,
        }
    }

    /// `path` as in messages and reports, and as [`Bases::of`] knows it.
    pub(super) fn name(&self, path: &Path) -> String {
        let inside = (self.modules.iter())
            .filter_map(|(start, base)| Some((start, path.strip_prefix(base).ok()?)))
            .min_by_key(|(_, rest)| rest.as_os_str().len());
        match inside {
            Some((start, rest)) => format!("{start}{}", rest.display()),
            None => {
                let path = path.strip_prefix(&self.project).unwrap_or(path);
                path.display().to_string()
            }
        }
    }

    pub(super) fn of(&self, at: &Option<At>) -> &Path {
        let file = at.as_ref().map_or("", |at| at.file.as_str());
        let mut modules = self.modules.iter();
        modules
            .find(|(start, _)| file.starts_with(start))
            .map_or(&self.project, |(_, base)| base)
    }
}

/// Load a module's code and return the table that is `caravel.<name>`.
pub(super) fn load(lua: &Lua, run: &Rc<RefCell<Run>>, module: Module) -> Result<Table> {
    let table = lua.create_table()?;
    let mut names = vec![];
    for resource in module.resources {
        let file = run.borrow().bases.name(&resource.path);
        let function: LuaValue = {
            // Held, so that a file declaring something as it loads is an error.
            let _held = run.borrow_mut();
            lua.load(&resource.code)
                .set_name(format!("@{file}"))
                .eval()?
        };
        let LuaValue::Function(function) = function else {
            bail!("{file} must end with `return function(p: Params) ... end`");
        };
        let name = resource.kind.name.clone();
        let name = name.rsplit('.').next().unwrap_or_default();
        table.raw_set(name, declaration(lua, run, resource, function)?)?;
        names.push(name.to_string());
    }
    strict(lua, &table, &format!("caravel.{}", module.name), names)?;
    Ok(table)
}

/// The function that declares a module's resource.
fn declaration(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    resource: LuauResource,
    function: Function,
) -> mlua::Result<Function> {
    let run = Rc::clone(run);
    lua.create_function(move |lua, params: LuaValue| {
        let at = caller(lua);
        let name = &resource.kind.name;
        let label = format!("{name} {}", identity_of(&params));
        let label = label.trim_end();
        let (recorded, base) = {
            let mut run = Run::begin(&run)?;
            let base = run.bases.of(&at).to_path_buf();
            run.within.push(Within {
                label: label.to_string(),
                at: at.clone(),
            });
            (run.resources.len(), base)
        };
        let result = declare(
            lua,
            &run,
            &resource,
            &function,
            params.clone(),
            &base,
            recorded,
        );
        let mut run = run.borrow_mut();
        run.within.pop();
        match result {
            Ok((handle, changed, callbacks)) => {
                let identity = identity_of(&params);
                run.react((name, &identity), changed, &callbacks, &at);
                Ok(handle)
            }
            Err(e) => {
                // Its `on_change` is still to run if part of it changed.
                let waits = params.as_table().map(|p| p.contains_key("on_change"));
                if waits.is_some_and(|w| w.unwrap_or(false)) && run.changed_since(recorded) {
                    run.owe(&Owed::id(name, &identity_of(&params)), &at);
                }
                let place = at_suffix(&at);
                let label = brief(&run.ctx.secrets, name, &identity_of(&params));
                let message = match run.failure.take() {
                    // Something it declared failed, and has said why.
                    Some(failure) => format!("{failure}\n  in {label}{place}"),
                    None => {
                        run.reject(name, identity_of(&params), &at, &e);
                        format!("{label}{place}: {e:#}")
                    }
                };
                Err(run.stop(message))
            }
        }
    })
}

/// Check the parameters, run the module's function and return what it returned.
fn declare(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    resource: &LuauResource,
    function: &Function,
    params: LuaValue,
    base: &Path,
    recorded: usize,
) -> Result<(Table, bool, Vec<Function>)> {
    let kind = &resource.kind;
    let (params, callbacks) = split_on_change(lua, params)?;
    if !params.is_table() {
        bail!("it takes a table, as in {}{{ ... }}", kind.name);
    }
    let params = resource.params.take(lua, params, "", base)?;
    if let Some(table) = params.as_table() {
        let known = kind.params["properties"].as_object();
        let known = known.map(|p| p.keys().cloned().collect());
        strict(lua, table, "p", known.unwrap_or_default())?;
    }
    let returned = function
        .call::<MultiValue>(params)
        .map_err(|e| anyhow::anyhow!("{}", first_cause(&e)))?;
    let returned = returned.into_iter().next().unwrap_or(LuaValue::Nil);
    let validate_only = run.borrow().validate_only;
    let handle = match (&resource.returns, returned) {
        (None, LuaValue::Nil) => lua.create_table()?,
        (None, _) => bail!("it returns a value, so it needs `export type Returns = {{ ... }}`"),
        // Properties of resources have no values then.
        (Some(_), LuaValue::Table(table)) if validate_only => table,
        (Some(returns), value) => returns
            .take(lua, value, "", base)
            .context("what it returned is not as in Returns")?
            .as_table()
            .cloned()
            .context("Returns is not a table")?,
    };
    let changed = run.borrow().changed_since(recorded);
    handle.raw_set("changed", changed)?;
    strict(lua, &handle, &kind.name, kind.properties.clone())?;
    Ok((handle, changed, callbacks))
}
