//! Commands run on a schedule, by systemd.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{Ensure, PATH, check_permissions, find_user};
use super::file::File;
use super::service::{journal, systemctl};
use super::{Action, Context, Resource, State};
use crate::command;
use crate::report::Change;

/// A command that systemd runs on a schedule.
///
/// This writes `/etc/systemd/system/<name>.timer` and `<name>.service`. The command runs with
/// `/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. What it prints goes to the
/// journal: `journalctl -u <name>`. `systemctl list-timers` shows when it runs next.
///
/// It starts within a minute of the scheduled time. If it is still running when it is due
/// again, that turn is skipped.
///
/// Every user of the system can read the command, so one that holds a secret is an error. Put
/// the secret in a `File` that the command reads.
///
/// ```lua
/// caravel.core.Timer{
///   name = "backup",
///   command = "/usr/local/bin/backup --all",
///   schedule = "Mon..Fri 02:30",
///   user = "backup",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Timer {
    /// Short name, used for the units.
    pub name: String,
    /// Whether it should be there. Defaults to `"present"`. `"absent"` does not stop a command
    /// that is already running.
    #[serde(default)]
    pub ensure: Ensure,
    /// The shell command. Required unless `ensure = "absent"`.
    pub command: Option<String>,
    /// When to run, as in systemd's `OnCalendar`: `"daily"`, `"Mon..Fri 02:30"` or `"*:0/15"`
    /// for every 15 minutes. `systemd-analyze calendar "<schedule>"` explains one. Required
    /// unless `ensure = "absent"`.
    pub schedule: Option<String>,
    /// User to run the command as. Defaults to `"root"`.
    pub user: Option<String>,
    /// Run at the next boot if the system was off at the scheduled time.
    #[serde(default)]
    pub persistent: bool,
    /// User who owns the unit files. Defaults to `"root"`.
    pub owner: Option<String>,
    /// Group of the unit files. Left alone if not set.
    pub group: Option<String>,
    /// Octal mode of the unit files. Defaults to `"0644"`.
    pub mode: Option<String>,
}

/// What a `Timer` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct TimerHandle {
    /// The name as declared.
    name: String,
    /// `"present"` or `"absent"`.
    ensure: String,
    /// Whether it changed, or in check mode would change.
    changed: bool,
    /// Run the command now and wait for it to finish, however long that takes; as an
    /// `on_change` value, at the end of the run. If it fails, so does the run.
    run: Action,
}

/// Where Caravel and administrators put units, and where packages do.
const UNITS: &str = "/etc/systemd/system";
const PACKAGED: [&str; 2] = ["/usr/lib/systemd/system", "/lib/systemd/system"];

/// Quote one argument of `ExecStart`, so that the program gets exactly `text`.
fn quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\t' => quoted.push_str("\\t"),
            // systemd replaces these before it starts the program.
            '%' => quoted.push_str("%%"),
            '$' => quoted.push_str("$$"),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

impl Timer {
    fn path(&self, kind: &str) -> PathBuf {
        Path::new(UNITS).join(format!("{}.{kind}", self.name))
    }

    fn user(&self) -> &str {
        self.user.as_deref().unwrap_or("root")
    }

    fn service_text(&self) -> Result<String> {
        let command = self.command.as_deref().context("command is required")?;
        Ok(format!(
            "# Managed by Caravel.\n[Unit]\nDescription={}\n\n[Service]\nType=oneshot\nUser={}\n\
             Environment=PATH={PATH}\nEnvironment=LANG=C.UTF-8\nExecStart=/bin/sh -c {}\n",
            self.name,
            self.user(),
            quote(command)
        ))
    }

    fn timer_text(&self) -> Result<String> {
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        let persistent = if self.persistent { "yes" } else { "no" };
        Ok(format!(
            "# Managed by Caravel.\n[Unit]\nDescription=Schedule of {}\n\n[Timer]\n\
             OnCalendar={schedule}\nPersistent={persistent}\n\n[Install]\nWantedBy=timers.target\n",
            self.name
        ))
    }

    /// The units as they should be: the service, then the timer.
    fn files(&self) -> Result<[File; 2]> {
        if self.ensure == Ensure::Absent {
            return Ok(["service", "timer"].map(|kind| File::absent(self.path(kind))));
        }
        let file = |kind, content| File {
            path: self.path(kind),
            content: Some(content),
            owner: Some(self.owner.clone().unwrap_or_else(|| "root".into())),
            group: self.group.clone(),
            mode: Some(self.mode.clone().unwrap_or_else(|| "0644".into())),
            ..File::default()
        };
        Ok([
            file("service", self.service_text()?),
            file("timer", self.timer_text()?),
        ])
    }

    /// Whether systemd has yet to read either unit, whether the timer is enabled, and whether
    /// it is waiting.
    fn status(&self) -> Result<(bool, bool, bool)> {
        let [service, timer] = ["service", "timer"].map(|kind| {
            let unit = format!("{}.{kind}", self.name);
            let properties = "--property=NeedDaemonReload,UnitFileState,ActiveState";
            systemctl(&["show", properties, "--", &unit])
        });
        let (service, timer) = (service?, timer?);
        let has = |show: &str, line: &str| show.lines().any(|l| l == line);
        let stale = "NeedDaemonReload=yes";
        Ok((
            has(&service, stale) || has(&timer, stale),
            has(&timer, "UnitFileState=enabled"),
            has(&timer, "ActiveState=active"),
        ))
    }

    fn check_schedule(&self) -> Result<()> {
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        let output = command::run(
            Command::new("systemd-analyze").args(["calendar", "--", schedule]),
            Some(std::time::Duration::from_secs(60)),
        )?;
        if !output.status.success() {
            bail!("invalid schedule: {}", output.explain());
        }
        Ok(())
    }
}

impl Resource for Timer {
    const TYPE: &'static str = "Timer";
    type Handle = TimerHandle;
    const ACTIONS: &'static [&'static str] = &["run"];

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        let word = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if !self.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !self.name.chars().all(word)
        {
            bail!(
                "name can hold letters, digits, '-', '_' and '.', got {:?}",
                self.name
            );
        }
        if self.name.ends_with(".timer") || self.name.ends_with(".service") {
            bail!("leave .timer and .service off the name");
        }
        check_permissions(
            self.ensure,
            self.owner.as_ref(),
            self.group.as_ref(),
            self.mode.as_ref(),
        )?;
        if self.ensure == Ensure::Absent {
            if self.command.is_some()
                || self.schedule.is_some()
                || self.user.is_some()
                || self.persistent
            {
                bail!("only name can be set with ensure = \"absent\"");
            }
            return Ok(());
        }
        let command = self.command.as_deref().context("command is required")?;
        if command.trim().is_empty() {
            bail!("command must not be empty");
        }
        if command.contains(|c: char| c.is_control() && c != '\n' && c != '\t') {
            bail!("command must not contain control characters");
        }
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        if schedule.trim().is_empty() || schedule.contains(char::is_control) {
            bail!("schedule must be one line, such as \"daily\"");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        if ctx.secret {
            bail!(
                "every user can read a timer's command, so it must not hold a secret; let the \
                 command read it from a File"
            );
        }
        if self.ensure == Ensure::Present {
            for dir in PACKAGED {
                for kind in ["service", "timer"] {
                    let unit = Path::new(dir).join(format!("{}.{kind}", self.name));
                    if unit.exists() {
                        bail!("{} exists; choose another name", unit.display());
                    }
                }
            }
            self.check_schedule()?;
            if find_user(self.user())?.is_none() && !ctx.may_be_supplied() {
                bail!("user {:?} does not exist", self.user());
            }
        }

        let mut changes = vec![];
        for file in self.files()? {
            let item = file.path.display().to_string();
            changes.extend(file.check(ctx)?.into_iter().map(|c| c.of(&item)));
        }
        let (stale, enabled, active) = self.status()?;
        if stale {
            changes.push(Change::new("daemon-reload", "needed", "done"));
        }
        let wanted = self.ensure == Ensure::Present;
        if enabled != wanted {
            changes.push(Change::new("enable", enabled, wanted));
        }
        if active != wanted {
            changes.push(Change::new("active", active, wanted));
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        let ctx = &ctx.quiet();
        let unit = format!("{}.timer", self.name);
        if self.ensure == Ensure::Absent {
            let (_, enabled, active) = self.status()?;
            if active {
                systemctl(&["stop", "--", &unit])?;
            }
            if enabled {
                systemctl(&["disable", "--", &unit])?;
            }
            for file in self.files()? {
                file.converge(ctx)?;
            }
            systemctl(&["daemon-reload"])?;
            return Ok(State::new());
        }
        for file in self.files()? {
            file.converge(ctx)?;
        }
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--", &unit])?;
        // Starting one that is active would leave it waiting for the old schedule.
        systemctl(&["restart", "--", &unit])?;
        Ok(State::new())
    }

    fn check_action(&self, _ctx: &Context, _action: &'static str) -> Result<Vec<Change>> {
        if self.ensure == Ensure::Absent {
            bail!("the timer is absent, so it cannot run");
        }
        Ok(vec![Change::new("command", "pending", "run")])
    }

    fn apply_action(&self, _action: &'static str, _changes: &[Change]) -> Result<State> {
        let unit = format!("{}.service", self.name);
        let mut start = Command::new("systemctl");
        if let Err(e) = command::run_ok(start.args(["start", "--", &unit]), None) {
            bail!("{e}\n{}", journal(&unit));
        }
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let ensure = match self.path("timer").exists() {
            true => "present",
            false => "absent",
        };
        Ok(State::from_iter([
            ("name".to_string(), Value::String(self.name.clone())),
            ("ensure".to_string(), json!(ensure)),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timer(parameters: Value) -> Result<Timer> {
        let mut all = json!({ "name": "x" });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), parameters) {
            all.extend(more);
        }
        let timer: Timer = serde_json::from_value(all)?;
        timer.validate()?;
        Ok(timer)
    }

    #[test]
    fn writes_units() {
        let fields = json!({ "command": "a", "schedule": "daily", "persistent": true });
        let daily = timer(fields).unwrap();
        let service = daily.service_text().unwrap();
        assert!(service.contains("\nUser=root\n"), "{service}");
        assert!(service.ends_with("\nExecStart=/bin/sh -c \"a\"\n"));
        let text = daily.timer_text().unwrap();
        assert!(text.contains("\nOnCalendar=daily\nPersistent=yes\n"));
    }

    #[test]
    fn quotes_what_systemd_would_change() {
        assert_eq!(
            quote("echo \"50%\" $HOME \\\n\tx"),
            r#""echo \"50%%\" $$HOME \\\n\tx""#
        );
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        for bad in [
            json!({ "command": "a" }),
            json!({ "schedule": "daily" }),
            json!({ "command": " ", "schedule": "daily" }),
            json!({ "command": "a\rb", "schedule": "daily" }),
            json!({ "command": "a", "schedule": "daily\nUnit=other.service" }),
            json!({ "command": "a", "schedule": "daily", "name": "x.timer" }),
            json!({ "command": "a", "schedule": "daily", "name": "../x" }),
            json!({ "command": "a", "schedule": "daily", "mode": "rw" }),
            json!({ "ensure": "absent", "command": "a" }),
        ] {
            assert!(timer(bad.clone()).is_err(), "{bad}");
        }
    }
}
