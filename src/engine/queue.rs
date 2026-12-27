//! The `on_change` callbacks waiting for the end of the run.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde_json::Value;

use super::run::{Method, Queued, Run};
use crate::command;
use crate::report::{Change, Status};

/// Run the queued `on_change` callbacks. After a failure they are only reported as not run.
///
/// Each runs once however many resources queued it. If a callback changes something that
/// queues one which has already run, that one runs again: a service restarted for its new
/// configuration must restart once more for the program built after that. It does not run
/// again because of itself, which would never end.
///
/// Changes whose callbacks did not run, or failed, stay in [`Run::owed`] for the next run.
pub(super) fn flush(run: &Rc<RefCell<Run>>, script_succeeded: bool) -> mlua::Result<()> {
    // How long the queue was when each callback last ran. It covers all entries before that.
    let mut covered: HashMap<usize, usize> = HashMap::new();
    // Those that did not run, or failed.
    let mut missed: HashSet<usize> = HashSet::new();
    let mut reasons: Vec<String> = vec![];
    let mut owed: HashSet<String> = HashSet::new();
    let mut error = None;
    let mut next = 0;
    loop {
        // Callbacks may queue more, so the borrow is not held while one runs.
        let (callback, because, at, method) = {
            let mut run = run.borrow_mut();
            let index = next;
            let Some(Queued {
                callback,
                because,
                at,
                mut chain,
                within,
            }) = run.queue.get(index).cloned()
            else {
                run.queue.clear();
                break;
            };
            next += 1;
            reasons.push(because.clone());
            let id = callback.to_pointer() as usize;
            if chain.contains(&id) {
                continue;
            }
            if covered.get(&id).is_some_and(|end| index < *end) {
                if missed.contains(&id) {
                    owed.insert(because);
                }
                continue;
            }
            let method = run.actions.get(&id).cloned();
            // A restart does what a reload would, if it comes later or came after this
            // reload was queued.
            if let Some(reload) = method.as_ref().filter(|m| m.action == "reload") {
                let restart = Method {
                    action: "restart".into(),
                    ..reload.clone()
                };
                let superseded = run.queue.iter().enumerate().any(|(i, queued)| {
                    let id = queued.callback.to_pointer() as usize;
                    run.actions.get(&id) == Some(&restart)
                        && (i > index || covered.get(&id).is_some_and(|end| index < *end))
                });
                if superseded {
                    continue;
                }
            }
            covered.insert(id, run.queue.len());
            chain.push(id);
            run.chain = chain;
            run.within = within;
            run.queued_at = at.clone();
            (callback, because, at, method)
        };
        let failed = || run.borrow().failure.is_some();
        if script_succeeded && error.is_none() && !failed() && command::interrupted() {
            error = Some(mlua::Error::runtime("interrupted"));
        }
        let id = callback.to_pointer() as usize;
        if !script_succeeded || error.is_some() || failed() {
            missed.insert(id);
            owed.insert(because);
            let mut record = match method {
                Some(method) => {
                    let mut record = run.borrow().record(&method.kind, method.resource, &at);
                    record
                        .changes
                        .push(Change::new(method.action, Value::Null, Value::Null));
                    record
                }
                None => run
                    .borrow()
                    .record("Callback", "on_change function".into(), &at),
            };
            record.status = Status::Skipped;
            run.borrow_mut().finish(record);
            continue;
        }
        let result = callback.call::<()>(());
        if result.is_err() || failed() {
            missed.insert(id);
            owed.insert(because);
        } else {
            missed.remove(&id);
        }
        error = result.err();
    }
    let mut run = run.borrow_mut();
    run.queued_at = None;
    run.chain.clear();
    run.within.clear();
    if !run.ctx.check {
        run.owed
            .done(reasons.iter().filter(|id| !owed.contains(*id)));
    }
    error.map_or(Ok(()), Err)
}
