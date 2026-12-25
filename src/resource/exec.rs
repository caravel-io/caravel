use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::json;

use super::{Context, Resource, State};
use crate::report::Change;

/// How much of a failed command's stderr goes into the error message.
const STDERR_TAIL: usize = 2000;

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Exec {
    /// Run with `/bin/sh -c`.
    pub command: String,
    /// Skip if this path exists.
    pub creates: Option<PathBuf>,
    /// Skip if this command succeeds. Runs in check mode too.
    pub unless: Option<String>,
    /// Skip unless this command succeeds. Runs in check mode too.
    pub onlyif: Option<String>,
    /// Working directory for the command and its guards.
    pub cwd: Option<PathBuf>,
}

impl Exec {
    fn run(&self, command: &str) -> Result<Output> {
        let mut shell = Command::new("/bin/sh");
        shell.arg("-c").arg(command).stdin(Stdio::null());
        if let Some(cwd) = &self.cwd {
            shell.current_dir(cwd);
        }
        shell
            .output()
            .with_context(|| format!("running {command:?}"))
    }

    fn skip(&self) -> Result<bool> {
        if self.creates.as_ref().is_some_and(|p| p.exists()) {
            return Ok(true);
        }
        // In check mode the working directory may not exist yet; guards can't run.
        if self.cwd.as_ref().is_some_and(|c| !c.is_dir()) {
            return Ok(false);
        }
        if let Some(unless) = &self.unless
            && self.run(unless)?.status.success()
        {
            return Ok(true);
        }
        if let Some(onlyif) = &self.onlyif
            && !self.run(onlyif)?.status.success()
        {
            return Ok(true);
        }
        Ok(false)
    }
}

impl Resource for Exec {
    const TYPE: &'static str = "Exec";

    fn name(&self) -> String {
        self.command.clone()
    }

    /// Running the same command twice is legitimate.
    fn key(&self) -> Option<String> {
        None
    }

    fn validate(&self) -> Result<()> {
        if self.command.trim().is_empty() {
            bail!("command must not be empty");
        }
        if self.creates.as_ref().is_some_and(|p| !p.is_absolute()) {
            bail!("creates must be an absolute path");
        }
        Ok(())
    }

    fn check(&self, _ctx: &Context) -> Result<Vec<Change>> {
        Ok(if self.skip()? {
            vec![]
        } else {
            vec![Change::new("command", "pending", "run")]
        })
    }

    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<State> {
        let output = self.run(&self.command)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let mut start = stderr.len().saturating_sub(STDERR_TAIL);
            while !stderr.is_char_boundary(start) {
                start += 1;
            }
            bail!(
                "command failed ({}): {}",
                output.status,
                stderr[start..].trim()
            );
        }
        let mut state = State::new();
        state.insert("exit_code".into(), json!(output.status.code()));
        state.insert(
            "stdout".into(),
            json!(String::from_utf8_lossy(&output.stdout)),
        );
        state.insert(
            "stderr".into(),
            json!(String::from_utf8_lossy(&output.stderr)),
        );
        Ok(state)
    }

    fn state(&self) -> Result<State> {
        let mut state = State::new();
        state.insert("command".into(), json!(self.command));
        Ok(state)
    }
}
