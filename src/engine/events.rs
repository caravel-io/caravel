//! The manifests in `[events]` of `Caravel.toml`, which run after the one that was asked for.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::Purpose;
use super::attempt::{Declared, joined, part, show};
use super::failure::{Before, Failure, POSSIBLE};
use super::run::Run;
use crate::command;
use crate::project::Events;

/// Runs one of the manifests, which is told what failed before it.
type Start<'a> = &'a dyn Fn(&Path, &Before) -> mlua::Result<()>;

/// Run what belongs to the outcome of a run, which is `first` if it has failed. Returns why the run failed in the end:
/// nothing here can turn a failure into a success.
pub(super) fn follow(
    run: &Rc<RefCell<Run>>,
    events: &Events,
    first: Option<Failure>,
    start: Start,
) -> Option<Failure> {
    // Who stops a run wants no more of it.
    if events.is_empty() || command::interrupted() {
        return first;
    }
    if !run.borrow().purpose.looks() {
        return first.or_else(|| rehearse(run, events, start));
    }
    let mut before = Before::Nothing;
    let mut failures = vec![];
    if let Some(mut failure) = first {
        show(&mut run.borrow_mut(), &mut failure, false, &None);
        before = Before::Failed(failure.clone());
        failures.push(failure);
    }
    let mut each = |key: &str, manifests: &[PathBuf]| {
        for manifest in manifests {
            if command::interrupted() {
                return;
            }
            let Some(mut failure) = one(run, manifest, &before, start) else {
                continue;
            };
            // A mistake in it may be what was found before the run.
            if failures
                .iter()
                .any(|f: &Failure| f.message == failure.message)
            {
                continue;
            }
            show(&mut run.borrow_mut(), &mut failure, false, &None);
            if !failures.is_empty() {
                failure.message = format!("{key} failed too: {}", failure.message);
            }
            failures.push(failure);
        }
    };
    // What a check cannot know is no failure to act on.
    if matches!(&before, Before::Failed(failure) if !failure.doubtful) {
        let main = Declared::set_aside(&mut run.borrow_mut());
        each("on_failure", &events.on_failure);
        main.put_back(&mut run.borrow_mut());
    }
    each("always", &events.always);
    joined(failures)
}

fn one(run: &Rc<RefCell<Run>>, manifest: &Path, before: &Before, start: Start) -> Option<Failure> {
    {
        let mut run = run.borrow_mut();
        run.reactions.start_afresh();
        // What the manifest before it has used does not matter here.
        run.unknown.set(false);
        run.asked.set(false);
    }
    part(run, &|_| start(manifest, before), None)
}

/// Run each as if nothing had failed and as if something had, to find mistakes.
fn rehearse(run: &Rc<RefCell<Run>>, events: &Events, start: Start) -> Option<Failure> {
    let all = |manifests: &[PathBuf], before: Before| {
        manifests.iter().find_map(|manifest| {
            let failure = one(run, manifest, &before, start)?;
            let run = run.borrow();
            // Code may give up for a reason that is only there after a failure, or that the run finds by itself.
            let expected =
                matches!(before, Before::Something(_)) || run.purpose == Purpose::Precheck;
            (run.counts(&failure) && !(failure.deliberate && expected)).then_some(failure)
        })
    };
    let aside = |manifests: &[PathBuf]| {
        POSSIBLE.into_iter().find_map(|what| {
            let others = Declared::set_aside(&mut run.borrow_mut());
            let failure = all(manifests, Before::Something(what));
            others.put_back(&mut run.borrow_mut());
            failure
        })
    };
    all(&events.always, Before::Nothing)
        .or_else(|| aside(&events.on_failure))
        .or_else(|| aside(&events.always))
}
