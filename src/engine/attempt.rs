//! `caravel.try`: code that may fail, with what to do then, and what to do in any case.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::Result;
use mlua::{Function, Lua, Table, Value as LuaValue};

use super::failure::{Failure, POSSIBLE};
use super::lua_env::lua_error;
use super::output::brief;
use super::run::{At, Run, at_suffix, caller};
use super::{Purpose, similar};
use crate::command;
use crate::output;
use crate::report::{Certain, Status};
use crate::resource::purge::{Files, Purges};

/// The type of `caravel.try` and its description, for editors.
pub const TYPE: &str = "(params: TryParams) -> ()";
pub const ABOUT: &str = "Run code that may fail, with what to do then in `on_failure`, and what to do in any case in \
                         `always`.\nAfter a failure, the run still ends as failed, unless `go_on` is set.";

/// Its parameters: the name, the type and the description of each.
pub const PARAMS: [(&str, &str, &str); 4] = [
    (
        "run",
        "() -> ()",
        "What to do. It stops at the first failure.",
    ),
    (
        "on_failure",
        "((failure: Failure) -> ())?",
        "What to do if `run` fails. It gets the failure, with `message`, `resource` and `at`.",
    ),
    (
        "always",
        "(() -> ())?",
        "What to do at the end, whether or not `run` or `on_failure` fail.",
    ),
    (
        "go_on",
        "boolean?",
        "Whether the manifest goes on after a failure in `run`, and the run is no failure because of it.\n\
         The default is `false`.",
    ),
];

/// What `on_failure` gets, in the same form.
pub const FAILURE: [(&str, &str, &str); 3] = [
    (
        "message",
        "string",
        "What went wrong, as in the output and in `error` of the report.",
    ),
    (
        "resource",
        "string?",
        "The resource that failed, such as `File /etc/motd`. `nil` if the code itself failed.",
    ),
    (
        "at",
        "string?",
        "Where that is in the code, such as `init.cvl:12`.",
    ),
];

/// One of the parts. The table is what has failed so far.
type Part<'a> = &'a dyn Fn(Option<Table>) -> mlua::Result<()>;

/// What [`attempt`] does.
pub(super) struct Parts<'a> {
    pub run: Part<'a>,
    pub on_failure: Option<Part<'a>>,
    pub always: Option<Part<'a>>,
    pub go_on: bool,
}

pub(super) fn add_try(lua: &Lua, caravel: &Table, run: &Rc<RefCell<Run>>) -> mlua::Result<()> {
    let run = Rc::clone(run);
    let function = lua.create_function(move |lua, params: LuaValue| {
        let at = caller(lua);
        let (functions, go_on) = read(&params).map_err(lua_error)?;
        // Refused where a declaration is, as in a template.
        drop(Run::begin(&run)?);
        let call = |name: &str| {
            let function = functions.get(name).cloned();
            function.map(|f| move |failure: Option<Table>| f.call::<()>(failure))
        };
        let (Some(body), on_failure, always) = (call("run"), call("on_failure"), call("always"))
        else {
            return Ok(());
        };
        let parts = Parts {
            run: &body,
            on_failure: on_failure.as_ref().map(|f| f as Part),
            always: always.as_ref().map(|f| f as Part),
            go_on,
        };
        attempt(lua, &run, &at, &parts)
    })?;
    caravel.set("try", function)
}

/// The functions in the parameters, by name, and `go_on`.
fn read(params: &LuaValue) -> Result<(HashMap<String, Function>, bool)> {
    let wrong = |message: &str| Certain::or_not(true, format!("caravel.try {message}"));
    let Some(table) = params.as_table() else {
        return Err(wrong(
            "takes a table, as in caravel.try{ run = ..., on_failure = ... }",
        ));
    };
    let mut functions = HashMap::new();
    let mut go_on = false;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        let LuaValue::String(key) = key else {
            return Err(wrong(
                "takes named parameters, as in run = function() ... end",
            ));
        };
        let key = key.to_string_lossy();
        let known = PARAMS.map(|(name, ..)| name);
        match (key.as_str(), value) {
            ("go_on", LuaValue::Boolean(value)) => go_on = value,
            ("go_on", _) => return Err(wrong("needs true or false as `go_on`")),
            (name, LuaValue::Function(f)) if known.contains(&name) => {
                functions.insert(key, f);
            }
            (name, _) if known.contains(&name) => {
                return Err(wrong(&format!("needs a function as `{name}`")));
            }
            (name, _) => {
                let close = similar(name, &known);
                return Err(wrong(&format!("has no parameter '{name}'{close}")));
            }
        }
    }
    if !functions.contains_key("run") {
        return Err(wrong("needs `run`"));
    }
    if !functions.contains_key("on_failure") && !functions.contains_key("always") {
        return Err(wrong("needs `on_failure` or `always`"));
    }
    Ok((functions, go_on))
}

/// Do the parts in turn. The error is what stops the code after this, and [`Run::failure`] then says why.
pub(super) fn attempt(
    lua: &Lua,
    run: &Rc<RefCell<Run>>,
    at: &Option<At>,
    parts: &Parts,
) -> mlua::Result<()> {
    if !run.borrow().purpose.looks() {
        return rehearse(lua, run, parts);
    }
    let first = part(run, parts.run, None);
    if command::interrupted() {
        // The next run begins anew, so nobody has to wait for more now.
        let interrupted = || Failure::in_code(&run.borrow(), &mlua::Error::runtime("interrupted"));
        let failure = first.unwrap_or_else(interrupted);
        return Err(run.borrow_mut().fail(failure));
    }
    let failed = first.is_some();
    let mut failures = vec![];
    if let Some(mut failure) = first {
        show(&mut run.borrow_mut(), &mut failure, true, at);
        // What a check cannot know is no reason to try what comes after a failure.
        let on_failure = parts.on_failure.filter(|_| !failure.doubtful);
        let given = failure.to_lua(lua, &run.borrow())?;
        failures.push(failure);
        if let Some(on_failure) = on_failure {
            let before = Declared::set_aside(&mut run.borrow_mut());
            let second = part(run, on_failure, Some(given));
            before.put_back(&mut run.borrow_mut());
            if let Some(mut second) = second {
                show(&mut run.borrow_mut(), &mut second, true, at);
                second.message = format!("on_failure failed too: {}", second.message);
                failures.push(second);
            }
        }
    }
    let coped = failures.len() < 2;
    let mut last = None;
    if let Some(always) = parts.always.filter(|_| !command::interrupted()) {
        last = part(run, always, None);
    }
    let mut run = run.borrow_mut();
    if let Some(mut last) = last {
        show(&mut run, &mut last, true, at);
        if failed {
            last.message = format!("always failed too: {}", last.message);
        }
        failures.push(last);
    } else if failed && coped && parts.go_on {
        run.handled = true;
        return Ok(());
    }
    match joined(failures) {
        Some(failure) => Err(run.fail(failure)),
        None => Ok(()),
    }
}

/// The first failure, with what the others say after it.
pub(super) fn joined(failures: Vec<Failure>) -> Option<Failure> {
    let messages: Vec<_> = failures.iter().map(|f| f.message.as_str()).collect();
    let message = messages.join("\n");
    let first = failures.into_iter().next()?;
    Some(Failure { message, ..first })
}

/// Do all parts to find mistakes in them, without looking at the system. Nothing has failed then, so `on_failure` must not
/// be held against what `run` declares: in a real run, that ended somewhere.
fn rehearse(lua: &Lua, run: &Rc<RefCell<Run>>, parts: &Parts) -> mlua::Result<()> {
    let stop = |failure: Failure| Err(run.borrow_mut().fail(failure));
    let first = part(run, parts.run, None);
    if let Some(failure) = first.as_ref() {
        if !failure.deliberate && run.borrow().counts(failure) {
            return stop(failure.clone());
        }
        // What `run` was to set is not there now.
        run.borrow().unknown.set(true);
    }
    for what in POSSIBLE {
        let Some(on_failure) = parts.on_failure else {
            break;
        };
        let (before, given, known) = {
            let mut run = run.borrow_mut();
            let given = Failure::stand_in(lua, &run, what)?;
            let before = Declared::set_aside(&mut run);
            (before, given, (run.unknown.get(), run.asked.get()))
        };
        let second = part(run, on_failure, Some(given));
        before.put_back(&mut run.borrow_mut());
        // It only runs after a failure, so giving up there is no mistake.
        if let Some(failure) = second
            && !failure.deliberate
            && run.borrow().counts(&failure)
        {
            return stop(failure);
        }
        // Usually it does not run at all, so what follows does not depend on it.
        let run = run.borrow();
        run.unknown.set(known.0);
        run.asked.set(known.1);
    }
    if let Some(always) = parts.always
        && let Some(failure) = part(run, always, None)
    {
        // The real run finds that out by itself.
        if failure.deliberate && run.borrow().purpose == Purpose::Precheck {
            run.borrow().unknown.set(true);
        }
        return stop(failure);
    }
    match first {
        Some(failure) if !parts.go_on => stop(failure),
        _ => Ok(()),
    }
}

/// Do one part, and take what has failed in it. Nothing of that code goes on after this.
pub(super) fn part(run: &Rc<RefCell<Run>>, part: Part, failure: Option<Table>) -> Option<Failure> {
    let depth = {
        let run = run.borrow();
        run.gave_up.set(false);
        run.within.len()
    };
    let outcome = part(failure);
    let mut run = run.borrow_mut();
    // Also if the code went on after a failure, with `pcall`.
    let resource = run.take_failure();
    let failure = resource.or_else(|| outcome.err().map(|e| Failure::in_code(&run, &e)))?;
    run.within.truncate(depth);
    run.reactions.reads.take();
    Some(failure)
}

/// Print a failure when it happens, as more follows. With `record`, the report has an entry for one that is no resource.
pub(super) fn show(run: &mut Run, failure: &mut Failure, record: bool, at: &Option<At>) {
    if failure.shown {
        return;
    }
    failure.shown = true;
    if record && failure.resource.is_none() {
        let mut record = run.record("Code", "in caravel.try".into(), at);
        record.status = Status::Failed;
        record.error = Some(failure.message.clone());
        run.resources.push(record);
    }
    let mut text = failure.message.clone();
    for within in run.within.iter().rev() {
        let (kind, name) = within.label.split_once(' ').unwrap_or((&within.label, ""));
        let label = brief(&run.ctx.secrets, kind, name);
        text += &format!("\n  in {label}{}", at_suffix(&within.at));
    }
    output::failure(&run.ctx.secrets.mask(&text));
    if let Some(details) = run.details.take().filter(|d| !d.is_empty()) {
        output::note(&run.ctx.secrets.mask(&details));
    }
}

/// What the rules about declaring things twice and about purges know. `on_failure` has its own: it may write what `run` was
/// to write, or a file in a folder that `run` was to purge.
#[derive(Default)]
pub(super) struct Declared {
    declared: HashMap<(String, String), Option<At>>,
    exclusive: Vec<(String, String, Option<At>)>,
    purges: Purges,
    files: Rc<Files>,
}

impl Declared {
    pub fn set_aside(run: &mut Run) -> Self {
        let mut other = Self::default();
        other.swap(run);
        other
    }

    pub fn put_back(mut self, run: &mut Run) {
        self.swap(run);
    }

    fn swap(&mut self, run: &mut Run) {
        std::mem::swap(&mut self.declared, &mut run.declared);
        std::mem::swap(&mut self.exclusive, &mut run.exclusive);
        std::mem::swap(&mut self.purges, &mut run.purges);
        std::mem::swap(&mut self.files, &mut run.ctx.files);
    }
}
