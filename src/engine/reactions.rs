//! What to do about changes: the `on_change` callbacks waiting for the end of the run, and what
//! `restart_if` and `reload_if` have to know. Both also for changes of runs that did not get to them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use anyhow::Result;
use mlua::Function;
use serde_json::Value;

use super::Purpose;
use super::run::{At, Run, Within};
use crate::command;
use crate::report::{Change, Status};
use crate::state::{Owed, Unsettled};

#[derive(Default)]
pub(super) struct Reactions {
    purpose: Purpose,
    /// Changes whose callbacks have not run yet, also from runs before this one.
    owed: Owed,
    /// What `restart_if` missed in runs before this one, and what has changed in this one.
    unsettled: Unsettled,
    /// All that was declared, by [`Owed::id`].
    seen: HashSet<String>,
    /// The resources whose `changed` was read since the last declaration, by [`Owed::id`]. Handles add to it.
    pub reads: Rc<RefCell<Vec<String>>>,
    /// Which functions are methods on handles, by function pointer.
    methods: HashMap<usize, Method>,

    queue: Vec<Queued>,
    /// How much of the queue has had its turn.
    next: usize,
    /// How long the queue was when each callback last ran. It covers all entries before that.
    covered: HashMap<usize, usize>,
    /// The callbacks that did not run, or failed, when they last had their turn.
    missed: HashSet<usize>,
    /// The resources whose callbacks did not run, or failed, by [`Owed::id`].
    left: HashSet<String>,
    /// The callback that is running, after those that led to it.
    chain: Vec<usize>,
    /// Position to record for a method called from the queue rather than from Lua.
    at: Option<At>,
}

/// A callback waiting for the end of the run.
#[derive(Clone)]
pub(super) struct Queued {
    pub callback: Function,
    /// The resource that queued it, by [`Owed::id`].
    because: String,
    /// Where the resource that queued it was declared.
    pub at: Option<At>,
    /// The callbacks that led to this one, if it was queued by one, as function pointers.
    chain: Vec<usize>,
    /// [`Run::within`] when it was queued.
    pub within: Vec<Within>,
}

impl Queued {
    fn id(&self) -> usize {
        self.callback.to_pointer() as usize
    }
}

/// A method on a handle.
#[derive(Clone, PartialEq)]
pub(super) struct Method {
    pub kind: String,
    pub resource: String,
    pub action: String,
}

impl Reactions {
    /// With what earlier runs left in `state`, the folder for that.
    pub fn read(purpose: Purpose, state: Option<&Path>) -> Result<Self> {
        Ok(Self {
            purpose,
            owed: Owed::read(state)?,
            unsettled: Unsettled::read(state)?,
            ..Self::default()
        })
    }

    // --- restart_if and reload_if --------------------------------------------

    /// Remember that something was declared, and whether it changed.
    pub fn declared(&mut self, id: String, changed: bool) {
        if changed && self.purpose.changes() {
            self.unsettled.changed(id.clone());
        }
        self.seen.insert(id);
    }

    /// Whether a run before this one changed something of `reads`, and stopped before `service` could
    /// act on it.
    pub fn is_missed(&self, reads: &[String], service: &str) -> bool {
        self.unsettled.is_missed(reads, service)
    }

    /// `service` has dealt with the changes of `reads`.
    pub fn settle(&mut self, reads: &[String], service: &str) {
        self.unsettled.settle(reads, service);
    }

    /// The run is over, and `complete` if it got to the end.
    pub fn finish(&mut self, complete: bool) {
        if self.purpose.changes() {
            self.unsettled.finish(complete.then_some(&self.seen));
        }
    }

    // --- on_change -----------------------------------------------------------

    /// Remember a change until its callbacks have run.
    pub fn owe(&mut self, id: &str, at: &Option<At>) {
        if self.purpose.changes() {
            let declared = at.as_ref().map(ToString::to_string).unwrap_or_default();
            self.owed.add(id, declared);
        }
    }

    /// Have the callbacks of a resource run at the end, if it changed now, or in an earlier run that did
    /// not get to them.
    pub fn react(
        &mut self,
        id: &str,
        changed: bool,
        callbacks: &[Function],
        at: &Option<At>,
        within: &[Within],
    ) {
        if callbacks.is_empty() {
            return;
        }
        if changed {
            self.owe(id, at);
        }
        // Validation runs every callback, so that examples in them are checked.
        if self.purpose.looks() && !changed && !self.owed.was(id) {
            return;
        }
        self.queue.extend(callbacks.iter().map(|callback| Queued {
            callback: callback.clone(),
            because: id.to_string(),
            at: at.clone(),
            chain: self.chain.clone(),
            within: within.to_vec(),
        }));
    }

    /// `function` is a method on a handle.
    pub fn is_method(&mut self, function: &Function, method: Method) {
        self.methods.insert(function.to_pointer() as usize, method);
    }

    /// Where the callback that is running now was declared.
    pub fn at(&self) -> Option<At> {
        self.at.clone()
    }

    /// The next callback that has to run. Tell [`Reactions::ran`] what came of it.
    ///
    /// Each runs once however many resources queued it. If a callback changes something that
    /// queues one which has already run, that one runs again: a service restarted for its new
    /// configuration must restart once more for the program built after that. It does not run
    /// again because of itself, which would never end.
    fn turn(&mut self) -> Option<Queued> {
        while let Some(queued) = self.queue.get(self.next).cloned() {
            let index = self.next;
            self.next += 1;
            let id = queued.id();
            if queued.chain.contains(&id) {
                continue;
            }
            if self.is_covered(id, index) {
                if self.missed.contains(&id) {
                    self.left.insert(queued.because);
                }
                continue;
            }
            if self.is_superseded(id, index) {
                continue;
            }
            self.covered.insert(id, self.queue.len());
            self.chain = queued.chain.clone();
            self.chain.push(id);
            self.at = queued.at.clone();
            return Some(queued);
        }
        None
    }

    /// Whether a callback has run since the entry at `index` was queued.
    fn is_covered(&self, id: usize, index: usize) -> bool {
        self.covered.get(&id).is_some_and(|end| index < *end)
    }

    /// A restart does what a reload would, if it comes later or came after this reload was queued.
    fn is_superseded(&self, id: usize, index: usize) -> bool {
        let Some(reload) = self.methods.get(&id).filter(|m| m.action == "reload") else {
            return false;
        };
        let restart = Method {
            action: "restart".into(),
            ..reload.clone()
        };
        self.queue.iter().enumerate().any(|(i, other)| {
            let id = other.id();
            self.methods.get(&id) == Some(&restart) && (i > index || self.is_covered(id, index))
        })
    }

    /// Whether a callback did what it is for.
    fn ran(&mut self, queued: &Queued, well: bool) {
        if well {
            self.missed.remove(&queued.id());
        } else {
            self.missed.insert(queued.id());
            self.left.insert(queued.because.clone());
        }
    }

    /// Another manifest begins, with a Lua of its own. Functions are known by their address, which it may use again.
    pub fn start_afresh(&mut self) {
        self.reads.take();
        self.methods.clear();
        self.queue.clear();
        self.next = 0;
        self.covered.clear();
        self.missed.clear();
        self.left.clear();
        self.chain.clear();
        self.at = None;
    }

    /// Every callback had its turn. Changes whose callbacks did not run, or failed, stay for the next run.
    fn emptied(&mut self) {
        self.at = None;
        self.chain.clear();
        let queue = std::mem::take(&mut self.queue);
        if self.purpose.changes() {
            let because = queue.iter().map(|queued| &queued.because);
            let done = because.filter(|id| !self.left.contains(*id));
            self.owed.done(done);
        }
    }
}

/// Run the queued `on_change` callbacks. After a failure they are only reported as not run.
pub(super) fn flush(run: &Rc<RefCell<Run>>, script_succeeded: bool) -> mlua::Result<()> {
    let mut error = None;
    loop {
        // Callbacks may queue more, so the borrow is not held while one runs.
        let Some(queued) = run.borrow_mut().reactions.turn() else {
            break;
        };
        run.borrow_mut().within = queued.within.clone();
        let failed = || run.borrow().failure.is_some();
        if script_succeeded && error.is_none() && !failed() && command::interrupted() {
            error = Some(mlua::Error::runtime("interrupted"));
        }
        let well = if !script_succeeded || error.is_some() || failed() {
            skip(&mut run.borrow_mut(), &queued);
            false
        } else {
            error = queued.callback.call::<()>(()).err();
            error.is_none() && !failed()
        };
        run.borrow_mut().reactions.ran(&queued, well);
    }
    let mut run = run.borrow_mut();
    run.within.clear();
    run.reactions.emptied();
    error.map_or(Ok(()), Err)
}

/// Report a callback that is not run.
fn skip(run: &mut Run, queued: &Queued) {
    let mut record = match run.reactions.methods.get(&queued.id()).cloned() {
        Some(method) => {
            let mut record = run.record(&method.kind, method.resource, &queued.at);
            let change = Change::new(method.action, Value::Null, Value::Null);
            record.changes.push(change);
            record
        }
        None => run.record("Callback", "on_change function".into(), &queued.at),
    };
    record.status = Status::Skipped;
    run.finish(record);
}

#[cfg(test)]
mod tests {
    use mlua::Lua;

    use super::*;

    /// Reactions, and functions by name: `restart` and `reload` are methods of one service.
    struct Bench {
        reactions: Reactions,
        functions: HashMap<&'static str, Function>,
        _lua: Lua,
    }

    impl Bench {
        fn new(state: Option<&Path>) -> Self {
            let lua = Lua::new();
            let mut reactions = Reactions::read(Purpose::Apply, state).unwrap();
            let mut functions = HashMap::new();
            for name in ["a", "b", "restart", "reload"] {
                let function = lua.create_function(|_, ()| Ok(())).unwrap();
                if name.starts_with('r') {
                    let method = Method {
                        kind: "Service".into(),
                        resource: "x".into(),
                        action: name.into(),
                    };
                    reactions.is_method(&function, method);
                }
                functions.insert(name, function);
            }
            Self {
                reactions,
                functions,
                _lua: lua,
            }
        }

        /// `resource` changed, and has these callbacks.
        fn changed(&mut self, resource: &str, callbacks: &[&str]) {
            self.declared(resource, true, callbacks);
        }

        fn declared(&mut self, resource: &str, changed: bool, callbacks: &[&str]) {
            let callbacks: Vec<_> = callbacks
                .iter()
                .map(|n| self.functions[n].clone())
                .collect();
            self.reactions
                .react(resource, changed, &callbacks, &None, &[]);
        }

        /// Run them all. `act` is what each does, and says whether that went well.
        fn flush(&mut self, mut act: impl FnMut(&mut Self, &str) -> bool) -> String {
            let mut ran = vec![];
            while let Some(queued) = self.reactions.turn() {
                let mut functions = self.functions.iter();
                let name = *functions.find(|(_, f)| **f == queued.callback).unwrap().0;
                ran.push(name);
                assert!(ran.len() < 20, "it never ends: {ran:?}");
                let well = act(self, name);
                self.reactions.ran(&queued, well);
            }
            self.reactions.emptied();
            ran.join(" ")
        }
    }

    #[test]
    fn each_runs_once_in_the_order_it_was_queued() {
        let mut bench = Bench::new(None);
        bench.changed("1", &["b", "a"]);
        bench.changed("2", &["a"]);
        bench.declared("3", false, &["restart"]);
        assert_eq!(bench.flush(|_, _| true), "b a");
    }

    #[test]
    fn a_restart_takes_the_place_of_a_reload() {
        for (first, second) in [("reload", "restart"), ("restart", "reload")] {
            let mut bench = Bench::new(None);
            bench.changed("1", &[first]);
            bench.changed("2", &[second]);
            assert_eq!(bench.flush(|_, _| true), "restart");
        }
        // One that was queued after the restart still has something to load.
        let mut bench = Bench::new(None);
        bench.changed("1", &["restart", "a"]);
        let ran = bench.flush(|bench, name| {
            if name == "a" {
                bench.changed("2", &["reload"]);
            }
            true
        });
        assert_eq!(ran, "restart a reload");
    }

    #[test]
    fn one_runs_again_for_a_later_change_but_not_because_of_itself() {
        let mut bench = Bench::new(None);
        bench.changed("1", &["a", "b"]);
        let ran = bench.flush(|bench, name| {
            // Both change something that the other, and they themselves, react to.
            bench.changed(name, &["a", "b"]);
            true
        });
        // `b` for the change of `a`, and `a` for that of `b`. Nothing that follows is new.
        assert_eq!(ran, "a b a");
    }

    #[test]
    fn what_did_not_go_well_is_left_for_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut bench = Bench::new(Some(dir.path()));
        bench.changed("1", &["a"]);
        bench.changed("2", &["b"]);
        // Covered by the one that failed.
        bench.changed("3", &["a"]);
        assert_eq!(bench.flush(|_, name| name == "b"), "a b");

        let mut next = Bench::new(Some(dir.path()));
        for resource in ["1", "2", "3"] {
            next.declared(resource, false, &["restart"]);
            assert_eq!(
                next.reactions.queue.len(),
                if resource == "3" { 2 } else { 1 }
            );
        }
        assert_eq!(next.flush(|_, _| true), "restart");
        let mut last = Bench::new(Some(dir.path()));
        last.declared("1", false, &["a"]);
        assert_eq!(last.flush(|_, _| true), "");
    }

    #[test]
    fn validation_runs_every_callback_and_remembers_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut bench = Bench::new(Some(dir.path()));
        bench.reactions.purpose = Purpose::Validate;
        bench.changed("1", &["a"]);
        assert_eq!(bench.flush(|_, _| false), "a");
        let mut next = Bench::new(Some(dir.path()));
        next.declared("1", false, &["a"]);
        assert_eq!(next.flush(|_, _| true), "");
    }
}
