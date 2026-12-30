//! Resources that a module defines in Luau, by declaring others.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use mlua::{Function, Lua, MultiValue, Table, Value as LuaValue};

use super::Purpose;
use super::declare::{Parse, register};
use super::defaults;
use super::lua_env::{first_cause, is_certain, stand_ins, strict, strict_handle};
use super::output::brief;
use super::params::{identity_of, split_on_change};
use super::run::{At, Run, Within, at_suffix, caller};
use crate::module::program::{Declaration, Program, Unchecked};
use crate::module::types::Paths;
use crate::module::{LuauResource, Module};
use crate::project::Project;
use crate::report::Certain;
use crate::state::Owed;

/// How deep resources of modules can be inside each other. It only has to be far more than anybody needs, and less than
/// what Lua can take.
const DEEPEST: usize = 50;

/// Where relative paths start, which depends on the file they are in: the project's base, or
/// that of the module the file belongs to.
pub(super) struct Bases {
    project: PathBuf,
    /// Names of files in each module start with the first. Longest first.
    modules: Vec<(String, PathBuf)>,
    /// The files that `require` ran.
    pub(super) loaded: RefCell<BTreeSet<PathBuf>>,
    /// The last error of a `require` that found nothing under a name that the code put together, such as from facts.
    pub(super) not_here: RefCell<Option<String>>,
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
            loaded: RefCell::default(),
            not_here: RefCell::default(),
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
        self.split(at).0
    }

    /// The base that a place in the code belongs to, and its file from there.
    fn split<'a>(&self, at: &'a Option<At>) -> (&Path, &'a str) {
        let file = at.as_ref().map_or("", |at| at.file.as_str());
        let mut inside = (self.modules.iter())
            .filter_map(|(start, base)| Some((base.as_path(), file.strip_prefix(start.as_str())?)));
        inside.next().unwrap_or((&self.project, file))
    }

    /// Remember that `require(name)` at `at` failed with `error`, unless that file has the name as it is.
    pub(super) fn missed(&self, at: &Option<At>, name: &str, error: &str) {
        let (base, file) = self.split(at);
        let code = std::fs::read_to_string(base.join(file)).unwrap_or_default();
        let written = ['"', '\'', '`'].map(|quote| code.contains(&format!("{quote}{name}{quote}")));
        if !file.is_empty() && !written.contains(&true) {
            *self.not_here.borrow_mut() = Some(error.to_string());
        }
    }

    /// Refuse a resource that is declared in `data/`: whoever reads a value there must not change the system by that.
    pub(super) fn refuse_in_data(&self, at: &Option<At>) -> Result<()> {
        if self.split(at).1.starts_with("data/") {
            bail!(
                "files in data/ only hold values; declare it in a profile, which reads them with require"
            );
        }
        Ok(())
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
    if let Some(program) = module.program {
        for (i, resource) in program.resources.iter().enumerate() {
            let kind = resource.kind.clone();
            register(lua, &table, run, kind, asking(&program, i))?;
            names.push(resource.name.clone());
        }
    }
    strict(lua, &table, &format!("caravel.{}", module.name), names)?;
    Ok(table)
}

/// Reads the parameters of a resource in Rust, the one at `index`, and has its program validate them.
fn asking(program: &Rc<Program>, index: usize) -> Parse {
    let program = Rc::clone(program);
    Box::new(move |lua, run, params| {
        let resource = &program.resources[index];
        let paths = Paths {
            base: &run.ctx.base_dir,
            must_exist: run.purpose != Purpose::Example,
        };
        let params = resource.params().take(lua, params, "", &paths)?;
        if !run.purpose.looks() && !program.fits() {
            return Ok(Rc::new(Unchecked));
        }
        let params = resource.params().json(&params)?;
        Ok(Rc::new(Declaration::new(
            &program, index, params, &run.ctx,
        )?))
    })
}

/// What declares a resource written in Luau.
fn declaration(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    resource: LuauResource,
    function: Function,
) -> mlua::Result<Table> {
    let run = Rc::clone(run);
    let resource = Rc::new(resource);
    let declared = Rc::clone(&resource);
    defaults::resource(lua, &declared.kind, move |lua, params| {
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
        let too_deep = run.borrow().within.len() > DEEPEST;
        let in_data = run.borrow().bases.refuse_in_data(&at);
        let result = in_data.and_then(|()| match too_deep {
            true => Err(Certain::or_not(
                true,
                format!(
                    "more than {DEEPEST} resources of modules are inside each other, so one uses itself without an end"
                ),
            )),
            false => declare(
                lua,
                &run,
                &resource,
                &function,
                params.clone(),
                &base,
                recorded,
            ),
        });
        let mut run = run.borrow_mut();
        run.within.pop();
        match result {
            Ok((handle, changed, callbacks)) => {
                let identity = identity_of(&params);
                run.react(&Owed::id(name, &identity), changed, &callbacks, &at);
                Ok(handle)
            }
            Err(e) => {
                // Its `on_change` is still to run if part of it changed.
                let waits = params.as_table().map(|p| p.contains_key("on_change"));
                let changed = run.changed_since(recorded);
                let id = Owed::id(name, &identity_of(&params));
                run.reactions.declared(id.clone(), changed);
                if waits.is_some_and(|w| w.unwrap_or(false)) && changed {
                    run.reactions.owe(&id, &at);
                }
                let place = at_suffix(&at);
                let label = brief(&run.ctx.secrets, name, &identity_of(&params));
                let Some(mut failure) = run.take_failure() else {
                    run.reject(name, identity_of(&params), &at, &e);
                    let message = format!("{label}{place}: {e:#}");
                    return Err(run.stop(message, e.is::<Certain>()));
                };
                // Something it declared failed, and has said why. If it uses itself, once is enough.
                let line = format!("  in {label}{place}");
                if !failure.message.lines().any(|l| l == line) {
                    failure.message += &format!("\n{line}");
                }
                Err(run.fail(failure))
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
    let identity = identity_of(&params);
    let (params, callbacks) = split_on_change(lua, params)?;
    if !params.is_table() {
        bail!("it takes a table, as in {}{{ ... }}", kind.name);
    }
    let paths = Paths {
        base,
        must_exist: run.borrow().purpose != Purpose::Example,
    };
    let params = resource.params.take(lua, params, "", &paths)?;
    let unread = stand_ins(&run.borrow(), kind, params.as_table())?;
    if let Some(table) = params.as_table() {
        let known = kind.params["properties"].as_object();
        let known = known.map(|p| p.keys().cloned().collect());
        strict(lua, table, "p", known.unwrap_or_default())?;
    }
    let returned = function
        .call::<MultiValue>(params)
        .map_err(|e| Certain::or_not(is_certain(&e), first_cause(&e)))?;
    let returned = returned.into_iter().next().unwrap_or(LuaValue::Nil);
    let looks = run.borrow().purpose.looks();
    let handle = match (&resource.returns, returned) {
        (None, LuaValue::Nil) => lua.create_table()?,
        (None, _) => bail!("it returns a value, so it needs `export type Returns = {{ ... }}`"),
        // Properties of resources have no values then.
        (Some(_), LuaValue::Table(table)) if !looks => table,
        (Some(returns), value) => returns
            .take(
                lua,
                value,
                "",
                &Paths {
                    must_exist: false,
                    ..paths
                },
            )
            .context("what it returned is not as in Returns")?
            .as_table()
            .cloned()
            .context("Returns is not a table")?,
    };
    let changed = run.borrow().changed_since(recorded);
    let id = Owed::id(&kind.name, &identity);
    run.borrow_mut().reactions.declared(id.clone(), changed);
    let shown = Rc::new(Cell::new(changed));
    strict_handle(lua, &run.borrow(), &handle, kind, id, shown, unread)?;
    Ok((handle, changed, callbacks))
}
