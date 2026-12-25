use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use nix::unistd::{Uid, User};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Context, Resource, State};
use crate::command::{self, Output};
use crate::report::Change;

const DEFAULT_TIMEOUT: u64 = 300;
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// A command, run with `/bin/sh -c`.
///
/// It runs every time unless a guard skips it, so add a guard or trigger it from
/// another resource's `on_change`. The environment is not inherited: the command gets a
/// fixed `PATH`, `HOME`, `LANG` and `LC_ALL`, plus `environment`. Put secrets there,
/// not in `command`.
///
/// A guard that exits 126 or 127 (not executable, not found) fails the run. On Debian
/// and Ubuntu `command -v` exits 127 for a missing tool, so test for a tool with
/// `onlyif = "command -v x >/dev/null || exit 1"`. The shell has no `pipefail`.
///
/// ```lua
/// caravel.core.Exec{
///   name = "initialise database",
///   command = "initdb -D /var/lib/db",
///   creates = "/var/lib/db/PG_VERSION",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Exec {
    /// The shell command.
    pub command: String,
    /// Shown in output and reports instead of the command.
    pub name: Option<String>,
    /// Skip if this absolute path exists.
    pub creates: Option<PathBuf>,
    /// Skip if this command succeeds. Runs in check mode too, so it must not change
    /// anything.
    pub unless: Option<String>,
    /// Skip unless this command succeeds. Runs in check mode too.
    pub onlyif: Option<String>,
    /// Absolute working directory for the command and its guards; `/` if omitted.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables.
    pub environment: Option<BTreeMap<String, String>>,
    /// Exit codes that count as success. Default `{0}`.
    pub returns: Option<Vec<i32>>,
    /// Seconds allowed per attempt, for the command and each guard. Default 300; 0
    /// disables.
    pub timeout: Option<u64>,
    /// Total attempts. Default 1.
    pub tries: Option<u32>,
    /// Seconds between attempts.
    pub delay: Option<u64>,
    /// Keep the command and its output off the screen and out of reports.
    #[serde(default)]
    pub sensitive: bool,
}

/// What an `Exec` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct ExecHandle {
    /// The command as declared.
    command: String,
    /// Exit code; `nil` if it did not run.
    exit_code: Option<i32>,
    /// First 1 MiB of standard output; `nil` if it did not run.
    stdout: Option<String>,
    /// First 1 MiB of standard error; `nil` if it did not run.
    stderr: Option<String>,
    /// Whether it ran, or in check mode would run.
    changed: bool,
}

enum Guard {
    Passed,
    Failed,
    /// The guard itself could not run, which says nothing about the system.
    Broken(String),
}

impl Exec {
    fn run(&self, command: &str) -> Result<Output> {
        let home = User::from_uid(Uid::effective())
            .ok()
            .flatten()
            .map_or_else(|| PathBuf::from("/"), |u| u.dir);
        let mut shell = Command::new("/bin/sh");
        shell
            .arg("-c")
            .arg(command)
            .env_clear()
            .env("PATH", PATH)
            .env("HOME", home)
            .env("LANG", "C.UTF-8")
            .env("LC_ALL", "C.UTF-8")
            .envs(self.environment.iter().flatten())
            .current_dir(self.cwd.as_deref().unwrap_or("/".as_ref()));
        let timeout = match self.timeout.unwrap_or(DEFAULT_TIMEOUT) {
            0 => None,
            seconds => Some(Duration::from_secs(seconds)),
        };
        command::run(&mut shell, timeout)
    }

    /// `text` unless it may reveal something secret.
    fn shown(&self, text: &str) -> String {
        if self.sensitive {
            "(hidden)".into()
        } else {
            text.to_string()
        }
    }

    fn guard(&self, guard: &str) -> Result<Guard> {
        let output = self
            .run(guard)
            .map_err(|e| anyhow!("guard {:?}: {e}", self.shown(guard)))?;
        Ok(match output.status.code() {
            Some(0) => Guard::Passed,
            Some(126 | 127) | None => Guard::Broken(format!(
                "guard {:?} could not run ({}): {}",
                self.shown(guard),
                output.status,
                self.shown(&output.explain())
            )),
            Some(_) => Guard::Failed,
        })
    }

    fn skip(&self, ctx: &Context) -> Result<bool> {
        if self.creates.as_ref().is_some_and(|p| p.exists()) {
            return Ok(true);
        }
        if let Some(cwd) = self.cwd.as_ref().filter(|c| !c.is_dir()) {
            if ctx.may_be_supplied() {
                return Ok(false);
            }
            bail!("working directory {} does not exist", cwd.display());
        }
        // (guard, the result that means "skip")
        for (guard, skip_when_passed) in [(&self.unless, true), (&self.onlyif, false)] {
            let Some(guard) = guard else { continue };
            match self.guard(guard)? {
                Guard::Passed if skip_when_passed => return Ok(true),
                Guard::Failed if !skip_when_passed => return Ok(true),
                // Check mode: the tool may not be installed yet.
                Guard::Broken(_) if ctx.check => return Ok(false),
                Guard::Broken(why) => bail!(why),
                _ => {}
            }
        }
        Ok(false)
    }

    fn attempt(&self) -> Result<Output> {
        let output = self.run(&self.command)?;
        let accepted = output
            .status
            .code()
            .is_some_and(|code| self.returns.as_deref().unwrap_or(&[0]).contains(&code));
        if !accepted {
            bail!(
                "command failed ({}): {}",
                output.status,
                self.shown(&output.explain())
            );
        }
        Ok(output)
    }
}

impl Resource for Exec {
    const TYPE: &'static str = "Exec";
    type Handle = ExecHandle;
    fn name(&self) -> String {
        match &self.name {
            Some(name) => name.clone(),
            None if self.sensitive => "(sensitive command)".into(),
            None => self.command.clone(),
        }
    }

    /// Running the same command twice is legitimate.
    fn keys(&self) -> Vec<String> {
        vec![]
    }

    fn validate(&self) -> Result<()> {
        if self.command.trim().is_empty() {
            bail!("command must not be empty");
        }
        for (field, path) in [("creates", &self.creates), ("cwd", &self.cwd)] {
            if path.as_ref().is_some_and(|p| !p.is_absolute()) {
                bail!("{field} must be an absolute path");
            }
        }
        if self.tries == Some(0) {
            bail!("tries must be at least 1");
        }
        if self.returns.as_ref().is_some_and(Vec::is_empty) {
            bail!("returns must list at least one exit code");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        Ok(if self.skip(ctx)? {
            vec![]
        } else {
            vec![Change::new("command", "pending", "run")]
        })
    }

    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<State> {
        let tries = self.tries.unwrap_or(1);
        let mut attempt = 1;
        let output = loop {
            match self.attempt() {
                Ok(output) => break output,
                Err(e) if attempt >= tries || command::interrupted() => return Err(e),
                Err(_) => {}
            }
            command::pause(Duration::from_secs(self.delay.unwrap_or(0)))?;
            attempt += 1;
        };
        let mut state = State::new();
        state.insert("exit_code".into(), json!(output.status.code()));
        state.insert("stdout".into(), json!(output.stdout));
        state.insert("stderr".into(), json!(output.stderr));
        Ok(state)
    }

    fn state(&self) -> Result<State> {
        let mut state = State::new();
        state.insert("command".into(), json!(self.command));
        Ok(state)
    }
}
