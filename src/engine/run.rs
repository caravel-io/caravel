//! The state of a run, and the steps it is made of: starting one, carrying it out, recording it
//! and stopping the run when it fails.

use std::cell::{Cell, RefCell, RefMut};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use mlua::{Function, Lua};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::Purpose;
use super::failure::Failure;
use super::module::Bases;
use super::output::{brief, print_resource};
use super::reactions::Reactions;
use crate::command;
use crate::report::{Change, Explained, ResourceReport, Status};
use crate::resource::file::File;
use crate::resource::purge::Purges;
use crate::resource::{Context, Instance, Kind, Resource as _, State, UNKNOWN};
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
    /// The folders that are purged, and the files that are written.
    pub purges: Purges,
    /// What has failed. While it is there, nothing more of the code runs. Only [`Run::fail`] and [`Run::take_failure`]
    /// change it.
    pub failure: Option<Failure>,
    /// Whether it is there, for the function that stops the code.
    pub stopped: Rc<Cell<bool>>,
    /// Whether something failed and the run went on, as `caravel.try` has `go_on`.
    pub handled: bool,
    /// Whether the code called `error`, or `assert` with something that is not so.
    pub gave_up: Rc<Cell<bool>>,
    /// What to do about changes.
    pub reactions: Reactions,
    /// What would change, in check mode.
    pub pending: Rc<RefCell<Vec<Pending>>>,
    /// Whether the `changed` of any resource was read.
    pub asked: Rc<Cell<bool>>,
    /// More about the failure, for the screen only.
    pub details: Option<String>,
    /// In check mode, whether code has read a property that has no value yet, as nothing was
    /// changed. It may be `nil` only because of that. With `loose`, also whether a file for another host is missing.
    pub unknown: Rc<Cell<bool>>,
    /// Whether code has read a property that nobody looked up, as the run does not look at the system, and got `nil` for it.
    pub missing: Rc<Cell<bool>>,
    /// See [`super::Options`], as for the next.
    pub purpose: Purpose,
    pub loose: bool,
    pub verbose: bool,
}

/// Something that would change, so that nobody can tell what a real run finds there.
pub(super) struct Pending {
    /// The number of its entry in the report.
    step: usize,
    kind: String,
    keys: Vec<String>,
    files: Vec<PathBuf>,
    /// Whether more would change than who may use it.
    is_content: bool,
    /// Whether all that is below its files would change too, as in an unpacked archive. A folder that is declared says nothing about that.
    is_deep: bool,
}

/// The change of something that depends on what only a real run knows.
fn not_known() -> Change {
    Change::new("unknown", "", "depends on an earlier change")
}

impl Pending {
    fn new(step: usize, resource: &dyn Instance, record: &ResourceReport) -> Self {
        let mut files = resource.writes();
        files.extend(resource.looks_at());
        // A path with a part that is not known could be any.
        files.retain(|file| !file.to_string_lossy().contains(UNKNOWN));
        let is_file = record.kind == File::TYPE;
        let has = |names: &[&str]| {
            let mut own = record.changes.iter().filter(|c| c.item.is_none());
            own.any(|c| names.contains(&&*c.property))
        };
        let is_deep = !is_file || has(&["ensure", "target", "unknown"]);
        if is_file && let Some(folder) = files.first().cloned() {
            let items = record.changes.iter().filter_map(|c| c.item.as_ref());
            files.extend(items.map(|item| folder.join(item)));
        }
        let of_access = |c: &Change| ["owner", "group", "mode"].contains(&&*c.property);
        Self {
            step,
            kind: record.kind.clone(),
            keys: resource.keys(),
            files,
            is_content: !record.changes.iter().all(of_access),
            is_deep,
        }
    }

    /// Whether it would change something about this path: itself, something in it, or a folder that all of it comes from.
    fn touches(&self, path: &Path) -> bool {
        let concerns = |file: &PathBuf| {
            file == path
                || self.is_content
                    && (file.starts_with(path) || self.is_deep && path.starts_with(file))
        };
        self.files.iter().any(concerns)
    }

    /// Whether it would change what `source` holds, which is a file or a folder.
    fn makes(&self, source: &Path) -> bool {
        self.is_content && self.touches(source)
    }

    /// Whether it is about `resource` too, which has the entry `own`, or none if it is only read.
    pub fn concerns(&self, own: Option<usize>, kind: &Kind, resource: &dyn Instance) -> bool {
        let same =
            || self.kind == kind.name && resource.keys().iter().any(|k| self.keys.contains(k));
        Some(self.step) != own && (same() || resource.looks_at().iter().any(|f| self.touches(f)))
    }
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
            Some(Failure { message, .. }) => Err(mlua::Error::runtime(format!(
                "not running: an earlier resource failed ({message})"
            ))),
            None => Ok(run),
        }
    }

    /// Bring a resource to its declared state, or carry out one of its actions, and record
    /// what happened. Returns the properties that say what it did.
    pub fn step(
        &mut self,
        kind: &Kind,
        resource: &dyn Instance,
        action: Option<&str>,
        at: &Option<At>,
    ) -> Result<State> {
        self.ctx
            .history
            .declaring(|| at.as_ref().map(ToString::to_string).unwrap_or_default());
        let started = Instant::now();
        let mut record = self.record(&kind.name, resource.name(), at);
        let result = match action.is_none() && self.is_from_pending(resource) {
            true => {
                record.status = Status::WouldChange;
                record.changes = vec![not_known()];
                Ok(State::from_iter([("changed".to_string(), true.into())]))
            }
            false => converge(kind, resource, action, &self.ctx, &mut record),
        };
        record.duration_ms = started.elapsed().as_millis() as u64;
        if let Err(e) = &result {
            record.status = Status::Failed;
            record.error = Some(format!("{e:#}"));
            self.details = e.downcast_ref::<Explained>().map(|e| e.details.clone());
        }
        // Also if it failed, as part of it may have changed.
        let changed = matches!(record.status, Status::Changed | Status::Failed);
        self.reactions.declared(
            Owed::id(&kind.name, &resource.identity()),
            changed && !record.changes.is_empty(),
        );
        if record.status == Status::WouldChange {
            self.would(&record, resource);
        }
        self.finish(record);
        result
    }

    /// In a check, remember that the next entry of the report would change something.
    fn would(&mut self, record: &ResourceReport, resource: &dyn Instance) {
        self.ctx.pending = true;
        let pending = Pending::new(self.resources.len(), resource, record);
        self.pending.borrow_mut().push(pending);
    }

    /// In a check, whether it takes its content from a file that an earlier declaration would change.
    fn is_from_pending(&self, resource: &dyn Instance) -> bool {
        let sources = resource.sources();
        let mut sources = sources.iter().map(|s| self.ctx.base_dir.join(s));
        let pending = self.pending.borrow();
        self.ctx.check && sources.any(|source| pending.iter().any(|p| p.makes(&source)))
    }

    /// In a check, record a declaration that has something in it that only a real run knows. So it would most likely change something.
    pub fn cannot_tell(
        &mut self,
        kind: &str,
        name: String,
        resource: &dyn Instance,
        at: &Option<At>,
    ) -> State {
        let mut record = self.record(kind, name, at);
        record.status = Status::WouldChange;
        record.changes = vec![not_known()];
        self.would(&record, resource);
        self.finish(record);
        State::from_iter([("changed".to_string(), true.into())])
    }

    /// In check mode, what the last entry of the report would change.
    pub fn would_change(&self) -> Vec<Change> {
        let last = self.resources.last().filter(|_| self.ctx.check);
        last.map(|r| r.changes.clone()).unwrap_or_default()
    }

    /// Show an entry of the report and add it.
    pub fn finish(&mut self, record: ResourceReport) {
        // Validating does nothing, so there is nothing to tell but what is wrong.
        if self.purpose.looks() {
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

    /// Stop the code, as the resource in the last entry of the report failed. Returns the error for Lua.
    pub fn stop(&mut self, message: String, certain: bool) -> mlua::Error {
        let last = self.resources.last();
        let at = last.and_then(|r| Some(format!("{}:{}", r.file.as_ref()?, r.line?)));
        let resource = last.map(|r| format!("{} {}", r.kind, r.name).trim_end().to_string());
        self.fail(Failure {
            message,
            resource,
            at,
            certain,
            deliberate: false,
            doubtful: false,
            shown: false,
            secret: false,
        })
    }

    /// Stop the code: nothing of it runs after this, until something takes the failure. Returns the error for Lua.
    pub fn fail(&mut self, failure: Failure) -> mlua::Error {
        let error = mlua::Error::runtime(&failure.message);
        self.failure = Some(failure);
        self.stopped.set(true);
        error
    }

    /// Take what has failed, so that code can run again.
    pub fn take_failure(&mut self) -> Option<Failure> {
        self.stopped.set(false);
        self.failure.take()
    }

    /// Whether a failure is one for sure. Before a run, little is known, and code that asks for `changed` may stop by
    /// itself because nothing is, but what it declares must be right.
    pub fn counts(&self, failure: &Failure) -> bool {
        // Code that gives up may do so because of the host. What was declared before that is still right or wrong.
        if self.loose {
            let doubtful = self.unknown.get() && failure.resource.is_none();
            return failure.certain || !(doubtful || failure.deliberate);
        }
        let known = !self.unknown.get() && (failure.resource.is_some() || !self.asked.get());
        self.purpose != Purpose::Precheck || known || failure.certain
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

    /// See [`Reactions::react`].
    pub fn react(&mut self, id: &str, changed: bool, callbacks: &[Function], at: &Option<At>) {
        self.reactions
            .react(id, changed, callbacks, at, &self.within);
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
    kind: &Kind,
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
    if changed && ctx.check {
        record.status = Status::WouldChange;
    } else if changed {
        match action {
            Some(action) => resource.apply_action(action, &record.changes)?,
            None => resource.apply(ctx, &record.changes)?,
        }
        record.status = Status::Changed;
    }
    let mut state = match kind.kept.is_empty() {
        true => State::new(),
        // Even if someone asked to stop: the change is made, and must be recorded as such.
        false => command::to_the_end(|| resource.state())?,
    };
    if resource.passes_secret(&ctx.secrets) {
        for stream in ["stdout", "stderr"] {
            if let Some(text) = state.get(stream).and_then(Value::as_str) {
                ctx.secrets.printed(text);
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::resource::archive::Archive;

    fn pending(resource: &dyn Instance, kind: &str, changes: Vec<Change>) -> Pending {
        let record = ResourceReport {
            kind: kind.into(),
            name: "x".into(),
            file: None,
            line: None,
            within: vec![],
            status: Status::WouldChange,
            changes,
            error: None,
            started_at: now(),
            duration_ms: 0,
        };
        Pending::new(0, resource, &record)
    }

    /// What would change, a path, whether something about it is not known then, and whether that is what it holds.
    #[test]
    fn what_a_check_does_not_know_after_a_change() {
        let file: File = serde_json::from_value(json!({ "path": "/srv/a" })).unwrap();
        let archive = json!({ "path": "/srv/a", "source": "a.tar" });
        let archive: Archive = serde_json::from_value(archive).unwrap();
        let change = |property: &'static str| Change::new(property, "", "");
        for (kind, changes, path, touches, makes) in [
            ("File", vec![change("content")], "/srv/a", true, true),
            ("File", vec![change("content")], "/srv", true, true),
            ("File", vec![change("content")], "/srv/b", false, false),
            ("File", vec![change("content")], "/srv/ab", false, false),
            ("File", vec![change("mode")], "/srv/a", true, false),
            ("File", vec![change("mode")], "/srv", false, false),
            ("File", vec![change("mode")], "/srv/a/b", false, false),
            // A folder that comes or goes takes all of it along, and so does a link.
            ("File", vec![change("ensure")], "/srv/a/b", true, true),
            ("File", vec![change("target")], "/srv/a/b", true, true),
            // One that is copied says which files.
            (
                "File",
                vec![change("content").of("b")],
                "/srv/a/b",
                true,
                true,
            ),
            (
                "File",
                vec![change("content").of("b")],
                "/srv/a",
                true,
                true,
            ),
            (
                "File",
                vec![change("content").of("b")],
                "/srv/a/c",
                false,
                false,
            ),
            (
                "File",
                vec![change("mode").of("b")],
                "/srv/a/b",
                true,
                false,
            ),
            ("File", vec![not_known()], "/srv/a", true, true),
            ("Archive", vec![change("source")], "/srv/a/b/c", true, true),
            ("Archive", vec![change("source")], "/srv", true, true),
            ("Archive", vec![change("owner")], "/srv/a/b", false, false),
            ("Archive", vec![change("source")], "/opt", false, false),
        ] {
            let resource: &dyn Instance = match kind {
                "File" => &file,
                _ => &archive,
            };
            let said = format!("{kind} {changes:?}, {path}");
            let pending = pending(resource, kind, changes);
            let path = Path::new(path);
            assert_eq!(
                (pending.touches(path), pending.makes(path)),
                (touches, makes),
                "{said}"
            );
        }
    }
}
