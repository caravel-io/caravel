//! One run of the agent.

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};

use super::memory::{LastRun, Pause, Source};
use crate::address::without_password;
use crate::command;
use crate::config::{self, Config};
use crate::engine::{self, Options, Purpose};
use crate::module::git::{Locked, Missing, Pin, Refused};
use crate::output;
use crate::project::{Project, inside};
use crate::report::{Mode, Report, Status, Summary};
use crate::reports;
use crate::state::{self, Lock, read, write};
use crate::time::now;
use crate::uplink;

/// The code to run: a folder, with the commit it is from if it comes from git.
struct Code {
    folder: PathBuf,
    locked: Locked,
    offline: bool,
    refused: Option<String>,
}

/// Delete a folder with code, or what is left of one. It loses its name first, as a folder named
/// after a commit is taken to hold all of it.
fn remove_code(path: &Path) -> std::io::Result<()> {
    let old = path.with_file_name(format!(".old-{}", uuid::Uuid::new_v4()));
    fs::rename(path, &old)?;
    fs::remove_dir_all(&old)
}

/// Get the code from git, or what was downloaded last if git cannot be reached or refuses.
///
/// That of another branch than in the settings is only for one run. So it does not replace the last
/// code, and the next run with the settings removes it.
fn download(state: &Path, pin: &Pin, in_settings: bool) -> Result<Code> {
    let (all, note) = (state.join("project"), state::file(state, "project.json"));
    let newest = pin.clone().resolve().and_then(|locked| {
        let folder = locked.folder_in(&all)?;
        Ok((folder, locked))
    });
    match newest {
        Ok((folder, locked)) if !in_settings => Ok(Code {
            folder,
            locked,
            offline: false,
            refused: None,
        }),
        Ok((folder, locked)) => {
            // The address may hold a password.
            write(&note, &locked, 0o600)?;
            // Only the last one is of use.
            let entries: Vec<_> = fs::read_dir(&all)?.collect::<Result<_, _>>()?;
            for path in entries.iter().map(fs::DirEntry::path) {
                if path != folder {
                    remove_code(&path).with_context(|| format!("removing {}", path.display()))?;
                }
            }
            Ok(Code {
                folder,
                locked,
                offline: false,
                refused: None,
            })
        }
        // To go on with the code of a branch that was deleted would hide that it is gone.
        Err(e) if e.is::<Missing>() => Err(e),
        Err(e) => {
            let last: Option<Locked> = read(&note)?;
            let last = last.filter(|last| last.pin == *pin && !command::interrupted());
            let Some(locked) = last.filter(|last| all.join(&last.commit).is_dir()) else {
                return Err(e);
            };
            complain!("{} {e:#}", output::warning());
            complain!("using the last code that was downloaded: {locked}");
            // Everyone may read this one.
            let refused =
                (e.downcast_ref::<Refused>()).map(|e| without_password(&e.line, &pin.git));
            Ok(Code {
                folder: locked.folder_in(&all)?,
                locked,
                offline: refused.is_none(),
                refused,
            })
        }
    }
}

/// What someone who starts a run by hand can choose.
#[derive(Default)]
pub struct Choice {
    /// Only look, which is not a run to remember.
    pub check: bool,
    pub diff: bool,
    /// Instead of the one in the settings.
    pub branch: Option<String>,
}

/// One run with the settings of this machine. Returns whether it went well.
///
/// There is always a report, also if there was nothing to apply or the run could not begin. Only
/// what someone tries by hand leaves none if it changes nothing: a check, or a branch that cannot be
/// used.
pub fn once(choice: &Choice) -> Result<bool> {
    let state = state::dir().or_else(|_| state::dir_despite_mistakes())?;
    // A check takes it too, or another run could remove the code that it reads.
    let doing = match choice.check {
        true => "someone is checking what the agent would do",
        false => "the agent is applying its manifest",
    };
    let _lock = Lock::take(&state, doing)?;
    // Read after waiting for other runs, so that these are as they are now.
    let config = match config::read() {
        Err(e) if !choice.check => {
            record_mistake(&state, &e)?;
            return Err(e);
        }
        config => config?,
    };
    if choice.branch.is_some() && config.source.is_none() {
        bail!(
            "--branch needs a [source] with the git repository, in {}",
            config::path().display()
        );
    }
    let pause = Pause::read(&state)?.filter(|_| !choice.check);
    let check = choice.check || pause.is_some();
    let mut last = LastRun {
        finished_at: now(),
        manifest: config.manifest.clone(),
        source: None,
        commit: None,
        offline: false,
        refused: None,
        mode: if check { Mode::Check } else { Mode::Apply },
        status: Status::Failed,
        error: None,
        summary: Summary::default(),
    };
    if let Some(pause) = &pause {
        say!("{pause}");
    }
    let (mut report, error) = match &config.manifest {
        Some(manifest) => match attempt(&state, &config, manifest, check, choice, &mut last) {
            Ok(mut report) => {
                add_refusal(&mut report, &mut last);
                report.print_summary();
                (report, None)
            }
            Err(e) => {
                let text = format!("{e:#}");
                // Everyone may read this one, and it is shown on one line.
                let address = config.source.as_ref().map(|s| s.pin()).transpose()?;
                let address = address.map(|pin| pin.git).unwrap_or_default();
                let line = text.lines().next().unwrap_or_default();
                last.error = Some(without_password(line, &address));
                let facts = engine::gather(&[config.facts_dir()], None)?;
                let mut report = engine::failed_report(&facts, check, &e)?;
                add_refusal(&mut report, &mut last);
                (report, Some(e))
            }
        },
        None => {
            say!("nothing to apply; {}", no_manifest());
            let facts = engine::gather(&[config.facts_dir()], None)?;
            (engine::empty_report(&facts, check)?, None)
        }
    };
    if choice.check || choice.branch.is_some() && error.is_some() {
        return error.map_or(Ok(report.succeeded()), Err);
    }
    report.commit = last.commit.clone();
    record(&state, &report, last)?;
    match error {
        Some(e) => Err(e),
        None => Ok(report.succeeded()),
    }
}

/// A run with old code, as git refused to give the newest, has failed, whatever that code did. Otherwise nobody
/// notices that new code does not arrive any more.
fn add_refusal(report: &mut Report, last: &mut LastRun) {
    let Some(refused) = &mut last.refused else {
        return;
    };
    // First, as it is one line, and an error of the manifest can be long.
    let error = report.error.take();
    let all = [Some(refused.as_str()), error.as_deref()];
    report.error = Some(all.into_iter().flatten().collect::<Vec<_>>().join("\n"));
    if error.is_some() && last.error.is_none() {
        // Not that error itself, as everyone can read this one.
        *refused += "; the manifest failed too, and `sudo caravel reports` says why";
    }
    report.finish();
}

/// Leave the report of a run where people, the server and `caravel agent status` find it.
fn record(state: &Path, report: &Report, last: LastRun) -> Result<()> {
    report.write(&state.join("report.json"))?;
    reports::keep(state, report);
    uplink::keep(state, report);
    let last = LastRun {
        finished_at: now(),
        status: report.status,
        summary: report.summary.clone(),
        ..last
    };
    write(&state::file(state, "last-run.json"), &last, 0o644)
}

/// Record a run that could not begin because the settings hold a mistake.
fn record_mistake(state: &Path, error: &anyhow::Error) -> Result<()> {
    let text = format!("{error:#}");
    // The first line says where it is, and the last one what it is. Between them is the line of the file.
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    let line = lines.next_back().map(|last| format!("{first}: {last}"));
    // Not with the folder in the settings, as that is not known.
    let report = engine::failed_report(&engine::gather(&[], None)?, false, error)?;
    let last = LastRun {
        finished_at: now(),
        manifest: None,
        source: None,
        commit: None,
        offline: false,
        refused: None,
        mode: Mode::Apply,
        status: Status::Failed,
        error: Some(line.unwrap_or_else(|| first.into())),
        summary: Summary::default(),
    };
    record(state, &report, last)
}

/// Get the code and apply it. `last` is told where it came from.
fn attempt(
    state: &Path,
    config: &Config,
    manifest: &Path,
    check: bool,
    choice: &Choice,
    last: &mut LastRun,
) -> Result<Report> {
    let options = Options {
        purpose: Purpose::of(check),
        diff: choice.diff,
        facts_dirs: vec![config.facts_dir()],
        state_dir: Some(state.into()),
        ..Options::default()
    };
    let path = match &config.source {
        Some(source) => {
            let usual = source.pin()?;
            let pin = match &choice.branch {
                Some(branch) => source.pin_of(branch)?,
                None => usual.clone(),
            };
            last.source = Some(Source::of(&pin));
            let code = download(state, &pin, pin == usual)?;
            if pin != usual {
                let (this, usual) = (&code.locked, &usual.version);
                say!("using branch {this} for this run only; the settings stay on {usual}");
            }
            last.commit = Some(code.locked.commit);
            last.offline = code.offline;
            last.refused = code.refused;
            let base = code.folder.canonicalize()?;
            let found = inside(&base, manifest);
            match found.with_context(|| format!("manifest {}", manifest.display())) {
                Ok(path) => path,
                // Only a project in the code itself can say what to do then.
                Err(e) if base.join(manifest).exists() || leads_up(manifest) => return Err(e),
                Err(e) => return not_there(&base.join(manifest), e, options, last),
            }
        }
        None if !manifest.exists() => {
            let error = anyhow!("there is no {}", manifest.display());
            return not_there(manifest, error, options, last);
        }
        None => {
            config::only_safe_files();
            config::refuse_open(manifest)?;
            // They run as the same user.
            if let Ok(project) = Project::open(manifest) {
                project
                    .events
                    .all()
                    .try_for_each(|file| config::refuse_open(file))?;
            }
            manifest.into()
        }
    };
    engine::apply(&path, options)
}

fn leads_up(path: &Path) -> bool {
    path.is_absolute() || path.components().any(|c| c == Component::ParentDir)
}

/// There is no manifest at `path`. The status says so, also if the project has events to run.
fn not_there(
    path: &Path,
    error: anyhow::Error,
    options: Options,
    last: &mut LastRun,
) -> Result<Report> {
    let text = format!("{error:#}");
    let report = engine::not_there(path, error, options)?;
    last.error = text.lines().next().map(str::to_string);
    Ok(report)
}

pub fn no_manifest() -> String {
    format!("set `manifest` in {}", config::path().display())
}
