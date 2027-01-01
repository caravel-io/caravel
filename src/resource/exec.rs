use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use nix::unistd::User;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::common::{as_user, clean_environment, need_user};
use super::{Action, Context, Resource, Sensitive};
use crate::command::{self, Output};
use crate::report::Change;
use crate::secrets::Session;

const DEFAULT_TIMEOUT: u64 = 300;

/// Variables that make a program load code or read files before it does anything else. These are the
/// ones that glibc ignores in a program that is setuid.
const LOADER: [&str; 14] = [
    "GCONV_PATH",
    "GETCONF_DIR",
    "GLIBC_TUNABLES",
    "HOSTALIASES",
    "LD_",
    "LOCALDOMAIN",
    "LOCPATH",
    "MALLOC_",
    "NIS_PATH",
    "NLSPATH",
    "RESOLV_HOST_CONF",
    "RES_OPTIONS",
    "TMPDIR",
    "TZDIR",
];

/// Such a variable goes by another name until the command runs as its user, as `setpriv` is still root.
const LATER: &str = "CARAVEL_LATER_";

/// A command, run with `/bin/sh -c`.
///
/// It runs every time unless a guard skips it, so add a guard or trigger it from
/// another resource's `on_change`. The environment is not inherited: the command gets a
/// fixed `PATH`, `HOME`, `LANG` and `LC_ALL`, plus `environment`. Secrets belong in
/// `environment` and not in `command`. So does text that you do not control, such as some facts, as the
/// shell would run what such text holds if it were in `command`. The umask is always `022`.
///
/// With `on_demand = true` it only runs when its `run` method is called, such as from another
/// resource's `on_change`.
///
/// A guard that exits 126 or 127 (not executable, not found) fails the run. On Debian
/// and Ubuntu `command -v` exits 127 for a missing tool, so test for a tool with
/// `onlyif = "command -v x >/dev/null || exit 1"`. The same goes for one that is ended by a
/// signal. In check mode, the command then counts as one that would run. The shell has no
/// `pipefail`.
///
/// The command has no terminal, and its standard input is empty, so it cannot ask anything. At
/// its timeout, or when Caravel is stopped, everything it started gets `SIGTERM`, and `SIGKILL`
/// two seconds later. What it leaves in the background goes on when the command ends, except
/// when the agent ran it: systemd then stops it with the agent. Send the output of such a
/// program to a file or `/dev/null`, or start it as a `Service`.
///
/// ```lua
/// caravel.core.Exec{
///   name    = "initialize database",
///   command = "initdb -D /var/lib/db",
///   creates = "/var/lib/db/PG_VERSION",
/// }
/// ```
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Exec {
    /// The shell command.
    pub command: String,
    /// Shown in output and reports instead of the command.
    pub name: Option<String>,
    /// Do not run where it is declared, only when `run` is called.
    #[serde(default)]
    pub on_demand: bool,
    /// Skip if this absolute path exists.
    pub creates: Option<PathBuf>,
    /// Skip if this command succeeds. Runs in check mode too, so it must not change
    /// anything.
    pub unless: Option<String>,
    /// Skip unless this command succeeds. Runs in check mode too.
    pub onlyif: Option<String>,
    /// Absolute working directory for the command and its guards; `/` if omitted.
    pub cwd: Option<PathBuf>,
    /// Run the command and its guards as this user, with their groups, `HOME`, `USER` and
    /// `LOGNAME`. Needs root, and Linux. The default is the user running Caravel.
    pub user: Option<String>,
    /// Extra environment variables.
    pub environment: Option<BTreeMap<String, String>>,
    /// Exit codes that count as success. Default `{0}`. For a command ended by a signal, it is
    /// 128 and the number of the signal, as in a shell.
    pub returns: Option<Vec<i32>>,
    /// Seconds allowed per attempt, for the command and each guard. Default 300; 0
    /// disables.
    pub timeout: Option<u64>,
    /// Total attempts. Default 1.
    pub tries: Option<u32>,
    /// Seconds between attempts, if there are several `tries`.
    pub delay: Option<u64>,
    #[serde(default)]
    pub sensitive: Sensitive,
    /// What came of running it, until [`Resource::state`] tells it.
    #[serde(skip)]
    ran: RefCell<Option<Ran>>,
}

/// What came of running the command, and how long the last attempt took.
struct Ran {
    output: Output,
    took: Duration,
}

/// What an `Exec` declaration returns.
#[derive(Serialize, JsonSchema)]
#[schemars(extend("x-changed" = "Whether it ran, or in check mode would run."))]
pub struct ExecHandle {
    /// The command as declared.
    #[schemars(extend("x-kept" = true))]
    command: String,
    /// Seconds that it took, such as `0.25`, without earlier `tries` that failed; `nil` if it did not run.
    #[schemars(extend("x-kept" = true))]
    duration: Option<f64>,
    /// Exit code; `nil` if it did not run. This, the duration and the output are of the last time that `run`
    /// was called, if it was.
    #[schemars(extend("x-kept" = true))]
    exit_code: Option<i32>,
    /// First 1 MiB of standard output; `nil` if it did not run.
    #[schemars(extend("x-kept" = true))]
    stdout: Option<String>,
    /// First 1 MiB of standard error; `nil` if it did not run.
    #[schemars(extend("x-kept" = true))]
    stderr: Option<String>,
    /// Run the command now, unless a guard skips it; as an `on_change` value, at the end
    /// of the run. Every call runs it again.
    run: Action,
}

enum Guard {
    Passed,
    Failed,
    /// The guard itself could not run, which says nothing about the system.
    Broken(String),
}

impl Exec {
    /// The declared `user`, which must exist.
    fn wanted_user(&self) -> Result<Option<User>> {
        self.user.as_deref().map(need_user).transpose()
    }

    fn run(&self, command: &str) -> Result<Output> {
        let user = self.wanted_user()?;
        let mut shell = as_user(user.as_ref(), "/bin/sh")?;
        let mut first = String::new();
        let mut environment = vec![];
        for (name, value) in self.environment.iter().flatten() {
            let word = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            if user.is_some() && word && LOADER.iter().any(|start| name.starts_with(start)) {
                first += &format!("export {name}=\"${LATER}{name}\"; unset {LATER}{name}; ");
                environment.push((format!("{LATER}{name}"), value));
            } else {
                environment.push((name.clone(), value));
            }
        }
        if !first.is_empty() {
            // The command is `$0` of this one.
            shell.args(["-c", "--", &format!("{first}exec /bin/sh -c -- \"$0\"")]);
        } else {
            shell.args(["-c", "--"]);
        }
        shell
            .arg(command)
            .env_clear()
            .envs(clean_environment(user.as_ref()))
            .envs(environment)
            .current_dir(self.cwd.as_deref().unwrap_or("/".as_ref()));
        let timeout = match self.timeout.unwrap_or(DEFAULT_TIMEOUT) {
            0 => None,
            seconds => Some(Duration::from_secs(seconds)),
        };
        command::run(&mut shell, timeout)
    }

    /// `text` unless it may reveal something secret.
    fn shown(&self, text: &str) -> String {
        if self.sensitive.is_on() {
            "(hidden)".into()
        } else {
            text.to_string()
        }
    }

    fn failure(&self, output: &Output) -> String {
        match self.sensitive.is_on() {
            true => format!("({}): (hidden)", output.status),
            false => output.failure(),
        }
    }

    fn guard(&self, guard: &str) -> Result<Guard> {
        let output = self
            .run(guard)
            .map_err(|e| anyhow!("guard {:?}: {e}", self.shown(guard)))?;
        Ok(match output.code() {
            Some(0) => Guard::Passed,
            // Above 128 a signal ended it.
            Some(126 | 127 | 129..=192) | None => Guard::Broken(format!(
                "guard {:?} could not run {}",
                self.shown(guard),
                self.failure(&output)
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
            let what = if cwd.exists() {
                "is not a directory"
            } else {
                "does not exist"
            };
            bail!("working directory {} {what}", cwd.display());
        }
        if ctx.need(self.wanted_user())?.is_none() {
            return Ok(false);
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

    /// What running it now would do: nothing if a guard skips it.
    fn pending(&self, ctx: &Context) -> Result<Vec<Change>> {
        Ok(if self.skip(ctx)? {
            vec![]
        } else {
            vec![Change::new("command", "pending", "run")]
        })
    }

    fn execute(&self) -> Result<()> {
        let tries = self.tries.unwrap_or(1);
        let mut attempt = 1;
        let ran = loop {
            let started = Instant::now();
            match self.attempt() {
                Ok(output) => {
                    let took = started.elapsed();
                    break Ran { output, took };
                }
                Err(e) if attempt >= tries || command::interrupted() => return Err(e),
                Err(_) => {}
            }
            command::pause(Duration::from_secs(self.delay.unwrap_or(0)))?;
            attempt += 1;
        };
        *self.ran.borrow_mut() = Some(ran);
        Ok(())
    }

    fn attempt(&self) -> Result<Output> {
        let output = self.run(&self.command)?;
        let accepted = output
            .code()
            .is_some_and(|code| self.returns.as_deref().unwrap_or(&[0]).contains(&code));
        if !accepted {
            bail!("command failed {}", self.failure(&output));
        }
        Ok(output)
    }
}

impl Resource for Exec {
    const TYPE: &'static str = "Exec";
    const NAMED_BY: &'static [&'static str] = &["command"];
    fn get_with() -> Option<Value> {
        None
    }
    type Handle = ExecHandle;

    fn name(&self) -> String {
        match &self.name {
            Some(name) => name.clone(),
            None if self.sensitive.is_on() => "(sensitive command)".into(),
            None => self.command.clone(),
        }
    }

    /// Running the same command twice is legitimate.
    fn keys(&self) -> Vec<String> {
        vec![]
    }

    fn passes_secret(&self, secrets: &Session) -> bool {
        let values = self.environment.iter().flatten().map(|(_, value)| value);
        let mut texts = values.chain([&self.command]);
        texts.any(|text| secrets.contains_secret(text))
    }

    fn identity(&self) -> String {
        format!("{:?}", (&self.name, &self.command, &self.user, &self.cwd))
    }

    fn validate(&self) -> Result<()> {
        let commands = [
            ("command", Some(&self.command)),
            ("unless", self.unless.as_ref()),
            ("onlyif", self.onlyif.as_ref()),
        ];
        for (field, command) in commands {
            if command.is_some_and(|c| c.trim().is_empty()) {
                bail!("{field} must not be empty");
            }
            if command.is_some_and(|c| c.contains('\0')) {
                bail!("{field} must not hold a zero byte");
            }
        }
        for (name, value) in self.environment.iter().flatten() {
            if name.is_empty() || name.contains(['=', '\0']) {
                bail!("invalid name {name:?} in environment");
            }
            if value.contains('\0') {
                bail!("{name} in environment must not hold a zero byte");
            }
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
        if self.on_demand {
            return Ok(vec![]);
        }
        self.pending(ctx)
    }

    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<()> {
        self.execute()
    }

    fn check_action(&self, ctx: &Context, _action: &str) -> Result<Vec<Change>> {
        self.pending(ctx)
    }

    fn apply_action(&self, _action: &str, _changes: &[Change]) -> Result<()> {
        self.execute()
    }

    fn state(&self) -> Result<Self::Handle> {
        // What it printed is only of the step before this, not of one before a guard skipped it.
        let ran = self.ran.take();
        let output = ran.as_ref().map(|ran| &ran.output);
        Ok(ExecHandle {
            command: self.command.clone(),
            duration: ran.as_ref().map(|ran| ran.took.as_millis() as f64 / 1000.0),
            exit_code: output.and_then(Output::code),
            stdout: output.map(|output| output.stdout.clone()),
            stderr: output.map(|output| output.stderr.clone()),
            run: Action,
        })
    }
}
