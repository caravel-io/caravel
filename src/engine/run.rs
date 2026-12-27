//! The state of a run, and the steps it is made of: starting one, carrying it out, recording it
//! and stopping the run when it fails.

use std::cell::{RefCell, RefMut};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use mlua::{Function, Lua};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::module::Bases;
use super::output::{brief, print_resource};
use crate::command;
use crate::report::{ResourceReport, Status};
use crate::resource::{Context, Instance, State};
use crate::state::Owed;

pub(super) struct Run {
    pub ctx: Context,
    pub bases: Rc<Bases>,
    /// The resources of modules that are being declared, each by the one before it.
    pub within: Vec<Within>,
    pub resources: Vec<ResourceReport>,
    /// Resources declared so far, with where each was declared.
    pub declared: HashMap<(String, String), Option<At>>,
    /// Starts of keys that belong to one declaration, by resource type.
    pub exclusive: Vec<(String, String, Option<At>)>,
    /// Directories being purged, the folder of what may stay in each, and where declared.
    pub purged: Vec<(PathBuf, PathBuf, Option<At>)>,
    /// The first resource failure. Once set, no further resource runs.
    pub failure: Option<String>,
    pub queue: Vec<Queued>,
    /// Changes whose callbacks have not run yet, also from runs before this one.
    pub owed: Owed,
    /// Which functions are methods on handles, by function pointer.
    pub actions: HashMap<usize, Method>,
    /// The callback being run from the queue, after those that led to it.
    pub chain: Vec<usize>,
    /// Position to record for an action called from the queue rather than from Lua.
    pub queued_at: Option<At>,
    /// See [`super::Options`], as for `verbose`.
    pub validate_only: bool,
    pub verbose: bool,
}

/// Where in the code something was declared, shown as `file:line`.
#[derive(Clone, Debug)]
pub(super) struct At {
    pub file: String,
    pub line: usize,
    /// If that is in a module, the declaration that led there.
    pub within: Option<String>,
}

/// A declaration of a module's resource.
#[derive(Clone)]
pub(super) struct Within {
    /// Its type and name.
    pub label: String,
    pub at: Option<At>,
}

/// An `on_change` callback waiting for the end of the run.
#[derive(Clone)]
pub(super) struct Queued {
    pub callback: Function,
    /// The resource that queued it, as in [`Run::owed`].
    pub because: String,
    /// Where the resource that queued it was declared.
    pub at: Option<At>,
    /// The callbacks that led to this one, if it was queued by one, as function pointers.
    pub chain: Vec<usize>,
    /// [`Run::within`] when it was queued.
    pub within: Vec<Within>,
}

/// A method on a handle.
#[derive(Clone, PartialEq)]
pub(super) struct Method {
    pub kind: String,
    pub resource: String,
    pub action: String,
}

/// A declaration can run Lua code of its own: functions called by its template.
const NESTED: &str = "a resource cannot be declared, restarted or reloaded while another is \
                      being declared, such as from a template, or as a module loads";

impl Run {
    /// Borrow the run for a new step, unless another is going on or one has failed.
    pub fn begin(run: &RefCell<Self>) -> mlua::Result<RefMut<'_, Self>> {
        let Ok(run) = run.try_borrow_mut() else {
            return Err(mlua::Error::runtime(NESTED));
        };
        match &run.failure {
            Some(failure) => Err(mlua::Error::runtime(format!(
                "not running: an earlier resource failed ({failure})"
            ))),
            None => Ok(run),
        }
    }

    /// Bring a resource to its declared state, or carry out one of its actions, and record
    /// what happened. Returns its properties.
    pub fn step(
        &mut self,
        kind: &str,
        resource: &dyn Instance,
        action: Option<&str>,
        at: &Option<At>,
    ) -> Result<State> {
        let started = Instant::now();
        let mut record = self.record(kind, resource.name(), at);
        let result = converge(resource, action, &self.ctx, &mut record);
        record.duration_ms = started.elapsed().as_millis() as u64;
        if let Err(e) = &result {
            record.status = Status::Failed;
            record.error = Some(format!("{e:#}"));
        }
        self.ctx.pending |= record.status == Status::WouldChange;
        self.finish(record);
        result
    }

    /// Show an entry of the report and add it.
    pub fn finish(&mut self, record: ResourceReport) {
        // Validating does nothing, so there is nothing to tell but what is wrong.
        if !self.validate_only {
            print_resource(self, &record);
        }
        self.resources.push(record);
    }

    /// Record a declaration that failed before there was a resource to check.
    pub fn reject(&mut self, kind: &str, name: String, at: &Option<At>, error: &anyhow::Error) {
        let mut record = self.record(kind, name, at);
        record.status = Status::Failed;
        record.error = Some(format!("{error:#}"));
        self.resources.push(record);
    }

    /// Stop the run: nothing is declared after this. Returns the error for Lua.
    pub fn stop(&mut self, message: String) -> mlua::Error {
        self.failure = Some(message.clone());
        mlua::Error::runtime(message)
    }

    /// Whether anything changed after the first `recorded` entries of the report.
    pub fn changed_since(&self, recorded: usize) -> bool {
        self.resources[recorded..]
            .iter()
            .any(|r| matches!(r.status, Status::Changed | Status::WouldChange))
    }

    /// The last entry of the report, as named in errors.
    pub fn last_label(&self) -> String {
        let last = self.resources.last();
        let (kind, name) = last.map_or(("", ""), |r| (&r.kind, &r.name));
        brief(&self.ctx.secrets, kind, name)
    }

    pub fn record(&self, kind: &str, name: String, at: &Option<At>) -> ResourceReport {
        ResourceReport {
            kind: kind.to_string(),
            name,
            file: at.as_ref().map(|a| a.file.clone()),
            line: at.as_ref().map(|a| a.line),
            within: self.within.iter().map(|w| w.label.clone()).collect(),
            status: Status::Unchanged,
            changes: vec![],
            error: None,
            started_at: now(),
            duration_ms: 0,
        }
    }

    /// Have the callbacks of a resource run at the end, if it changed now, or in an earlier run that
    /// did not get to them.
    pub fn react(
        &mut self,
        (kind, name): (&str, &str),
        changed: bool,
        callbacks: &[Function],
        at: &Option<At>,
    ) {
        if callbacks.is_empty() {
            return;
        }
        let because = Owed::id(kind, name);
        if changed {
            self.owe(&because, at);
        }
        // Validation runs every callback, so that examples in them are checked.
        if !(self.validate_only || changed || self.owed.has(&because)) {
            return;
        }
        for callback in callbacks {
            self.queue.push(Queued {
                callback: callback.clone(),
                because: because.clone(),
                at: at.clone(),
                chain: self.chain.clone(),
                within: self.within.clone(),
            });
        }
    }

    /// Remember a change until its callbacks have run.
    pub fn owe(&mut self, id: &str, at: &Option<At>) {
        if !self.ctx.check {
            let declared = at.as_ref().map(ToString::to_string).unwrap_or_default();
            self.owed.add(id, declared);
        }
    }

    /// `at`, to be shown when something else is being declared.
    pub fn place(&self, at: &Option<At>) -> Option<At> {
        let within = self.within.first();
        at.clone().map(|at| At {
            within: within.map(|w| format!("{}{}", w.label, at_suffix(&w.at))),
            ..at
        })
    }
}

/// Check a resource, or one of its actions, and unless in check mode make the changes found.
fn converge(
    resource: &dyn Instance,
    action: Option<&str>,
    ctx: &Context,
    record: &mut ResourceReport,
) -> Result<State> {
    record.changes = match action {
        Some(action) => resource.check_action(ctx, action)?,
        None => resource.check(ctx)?,
    };
    let changed = !record.changes.is_empty();
    let mut extra = State::new();
    if changed && ctx.check {
        record.status = Status::WouldChange;
    } else if changed {
        extra = match action {
            Some(action) => resource.apply_action(action, &record.changes)?,
            None => resource.apply(ctx, &record.changes)?,
        };
        record.status = Status::Changed;
    }
    // Even if someone asked to stop: the change is made, and must be recorded as such.
    let mut state = command::to_the_end(|| resource.state())?;
    state.extend(extra);
    state.insert("changed".into(), changed.into());
    Ok(state)
}

/// Whether the state that [`Run::step`] returned says that something changed.
pub(super) fn has_changed(state: &State) -> bool {
    state.get("changed") == Some(&Value::Bool(true))
}

impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)?;
        match &self.within {
            Some(within) => write!(f, ", in {within}"),
            None => Ok(()),
        }
    }
}

/// The Lua line that called the current Rust function.
pub(super) fn caller(lua: &Lua) -> Option<At> {
    lua.inspect_stack(1, |d| {
        let source = d.source().source?;
        Some(At {
            file: source.strip_prefix('@')?.to_string(),
            line: d.current_line()?,
            within: None,
        })
    })
    .flatten()
}

/// " at file:line", or nothing.
pub(super) fn at_suffix(at: &Option<At>) -> String {
    at.as_ref().map(|a| format!(" at {a}")).unwrap_or_default()
}

pub(super) fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_default()
}
