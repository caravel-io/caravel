//! Commands run on a schedule, by systemd.

use std::fs::{self, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    Ensure, MANAGED, Owner, PATH, check_name, check_permissions, ensure_of, need_user, parse_mode,
    refuse_foreign, tool,
};
use super::file::File;
use super::service::{STALE, explained, is_stale, moment, systemctl};
use super::{Action, Asked, Context, Resource};
use crate::command;
use crate::report::Change;

/// A command that systemd runs on a schedule.
///
/// This writes `/etc/systemd/system/<name>.timer` and `<name>.service`. The command runs with
/// `/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. What it prints goes to the
/// journal: `journalctl -u <name>`. `systemctl list-timers` shows when it runs next.
///
/// If it is still running when it is due again, that turn is skipped. One that hangs therefore never runs again,
/// unless you set a `timeout`.
///
/// Both files belong to Caravel. It is an error if there is a unit of that name already, from a package
/// or made by hand. To turn off a timer from a package, use `Service{ name = "<name>.timer" }`.
/// What `systemctl edit` adds, in files in `<name>.service.d` and `<name>.timer.d`, stays as long as it is about something
/// else, such as `Nice=`. A file there that changes the command, the user, the schedule or another thing that you
/// can declare here is deleted, and the [history](../guide/history.md) keeps it.
///
/// Every user of the system can read the command, so one that holds a secret is an error. Put
/// the secret in a `File` that the command reads.
///
/// ```lua
/// caravel.core.Timer{
///   name     = "backup",
///   command  = "/usr/local/bin/backup --all",
///   schedule = "Mon..Fri 02:30",
///   user     = "backup",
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
    /// for every 15 minutes. `systemd-analyze calendar "<schedule>"` explains one, and says if it
    /// never comes, as for `"*-02-30"`. When it changes, the command waits for the next time that is
    /// still to come. Required unless `ensure = "absent"`.
    pub schedule: Option<String>,
    /// User to run the command as. Defaults to `"root"`.
    pub user: Option<String>,
    /// Run at the next boot if the system was off at the scheduled time.
    #[serde(default)]
    pub persistent: bool,
    /// How long the command may take, such as `"1h"` or `"90min"`, in the
    /// [form](https://www.freedesktop.org/software/systemd/man/latest/systemd.time.html#Parsing%20Time%20Spans) that
    /// systemd takes. Then systemd stops it, and the job has failed. Without it there is no limit, and a job that
    /// hangs is never started again.
    pub timeout: Option<String>,
    /// User who owns the unit files. Defaults to `"root"`.
    pub owner: Option<Owner>,
    /// Group of the unit files. Left alone if not set.
    pub group: Option<Owner>,
    /// Octal mode of the unit files. Defaults to `"0644"`. One that others can write is an error.
    pub mode: Option<String>,
}

/// What a `Timer` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct TimerHandle {
    /// The name as declared.
    name: String,
    /// `"present"` or `"absent"`.
    ensure: String,
    /// The unit file with the schedule.
    path: String,
    /// When it runs next, in seconds since 1970, to compare with `os.time()`; `nil` if it is not active.
    next: Asked<i64>,
    /// When it last ran by itself, in the same form; `nil` if it has not since the system started, or, with
    /// `persistent`, if it never has.
    last: Asked<i64>,
    /// Run the command now and wait for it to finish, however long that takes; as an
    /// `on_change` value, at the end of the run. If it is running already, this waits for that and
    /// then runs it again. If it fails, so does the run.
    run: Action,
}

/// Where Caravel and administrators put units, and where packages do.
const UNITS: &str = "/etc/systemd/system";
const PACKAGED: [&str; 3] = [
    "/usr/local/lib/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];
/// Linux cannot start a program with a longer argument.
const MAX_COMMAND: usize = 128 * 1024 - 1;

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

/// What a file of `systemctl edit` must not change, as it is declared.
const DECLARED: [(&str, &[&str]); 2] = [
    (
        "service",
        &[
            "Type",
            "ExecStart",
            "User",
            "DynamicUser",
            "TimeoutStartSec",
            "TimeoutSec",
        ],
    ),
    (
        "timer",
        &[
            "OnActiveSec",
            "OnBootSec",
            "OnStartupSec",
            "OnUnitActiveSec",
            "OnUnitInactiveSec",
            "OnCalendar",
            "Persistent",
            "Unit",
        ],
    ),
];

/// Whether a unit file sets one of `keys`.
fn sets(text: &str, keys: &[&str]) -> bool {
    let mut names = text.lines().filter_map(|line| line.split_once('='));
    names.any(|(name, _)| keys.contains(&name.trim()))
}

/// Refuse a time span that systemd would ignore with only a line in its log, or take for "no limit".
fn check_span(span: &str) -> Result<()> {
    let part = "[0-9]+(\\.[0-9]+)? *(us|usec|ms|msec|s|sec|seconds?|m|min|minutes?|h|hr|hours?|d|days?|w|weeks?)";
    let fits = Regex::new(&format!("^ *([0-9]+|{part}( *{part})*) *$"))?.is_match(span);
    if !fits || !span.contains(|c: char| ('1'..='9').contains(&c)) {
        bail!("timeout must be a time such as \"90min\" or \"1h 30min\", got {span:?}");
    }
    Ok(())
}

impl Timer {
    fn path(&self, kind: &str) -> PathBuf {
        Path::new(UNITS).join(format!("{}.{kind}", self.name))
    }

    /// What makes the timer start with the system.
    fn link(&self) -> PathBuf {
        let wants = Path::new(UNITS).join("timers.target.wants");
        wants.join(format!("{}.timer", self.name))
    }

    /// Where systemd notes when a persistent timer ran last.
    fn stamp(&self) -> PathBuf {
        PathBuf::from(format!("/var/lib/systemd/timers/stamp-{}.timer", self.name))
    }

    /// Refuse units that are not from Caravel.
    fn check_units(&self) -> Result<()> {
        for kind in ["service", "timer"] {
            for dir in PACKAGED {
                let unit = Path::new(dir).join(format!("{}.{kind}", self.name));
                if unit.exists() {
                    bail!(
                        "{} exists; choose another name, or use Service to turn off a timer of a \
                         package",
                        unit.display()
                    );
                }
            }
            let unit = self.path(kind);
            if fs::read_link(&unit).is_ok_and(|to| to == Path::new("/dev/null")) {
                let name = format!("{}.{kind}", self.name);
                bail!("{name} is masked; if that is not on purpose, run systemctl unmask {name}");
            }
            refuse_foreign(&unit, "choose another name, or remove it with File")?;
        }
        Ok(())
    }

    fn user(&self) -> &str {
        self.user.as_deref().unwrap_or("root")
    }

    fn service_text(&self) -> Result<String> {
        let command = self.command.as_deref().context("command is required")?;
        let limit = self.timeout.as_ref();
        let limit = limit.map_or(String::new(), |time| format!("TimeoutStartSec={time}\n"));
        Ok(format!(
            "{MANAGED}[Unit]\nDescription={}\nStartLimitIntervalSec=0\n\n[Service]\nType=oneshot\nUser={}\n\
             Environment=PATH={PATH}\nEnvironment=LANG=C.UTF-8\n{limit}ExecStart=/bin/sh -c -- {}\n",
            self.name,
            self.user(),
            quote(command)
        ))
    }

    fn timer_text(&self) -> Result<String> {
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        let persistent = if self.persistent { "yes" } else { "no" };
        Ok(format!(
            "{MANAGED}[Unit]\nDescription=Schedule of {}\n\n[Timer]\n\
             OnCalendar={schedule}\nAccuracySec=1s\nPersistent={persistent}\n\n[Install]\nWantedBy=timers.target\n",
            self.name
        ))
    }

    /// The files of `systemctl edit` for a unit that change what is declared, as files to remove.
    fn overrides(&self, kind: &str) -> Result<Vec<File>> {
        let dir = PathBuf::from(format!("{}.d", self.path(kind).display()));
        let mut found = vec![];
        if self.ensure == Ensure::Absent || !dir.is_dir() {
            return Ok(found);
        }
        let keys = DECLARED.iter().find(|(of, _)| *of == kind);
        let keys = keys.map_or(&[][..], |(_, keys)| keys);
        let reading = || format!("reading {}", dir.display());
        for entry in fs::read_dir(&dir).with_context(reading)? {
            let path = entry.with_context(reading)?.path();
            // systemd reads no others.
            if path.extension().is_some_and(|e| e == "conf") {
                let text =
                    fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                if sets(&String::from_utf8_lossy(&text), keys) {
                    found.push(File::absent(path));
                }
            }
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(found)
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
            let properties = format!("--property=ActiveState,{STALE}");
            let show = systemctl(&["show", &properties, "--", &unit])?;
            anyhow::Ok((is_stale(&unit, &show), show))
        });
        let ((service_stale, _), (timer_stale, timer)) = (service?, timer?);
        // `show` gives what systemd remembers, not what is on the disk. This one fails if it is not.
        let mut enabled = tool("systemctl");
        enabled.args(["is-enabled", "--", &format!("{}.timer", self.name)]);
        let enabled = command::run(&mut enabled, Some(Duration::from_secs(60)))?;
        Ok((
            service_stale || timer_stale,
            enabled.stdout.trim() == "enabled",
            timer.lines().any(|l| l == "ActiveState=active"),
        ))
    }

    fn check_schedule(&self) -> Result<()> {
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        let output = command::run(
            tool("systemd-analyze").args(["calendar", "--", schedule]),
            Some(Duration::from_secs(60)),
        )?;
        if !output.status.success() {
            bail!("invalid schedule: {}", output.explain());
        }
        Ok(())
    }
}

impl Resource for Timer {
    const TYPE: &'static str = "Timer";
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = TimerHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => ["service", "timer"].map(|kind| self.path(kind)).into(),
        }
    }

    fn validate(&self) -> Result<()> {
        check_name(&self.name, "-_.")?;
        if self.name.ends_with(".timer") || self.name.ends_with(".service") {
            bail!("leave .timer and .service off the name");
        }
        check_permissions(
            self.ensure,
            self.owner.as_ref(),
            self.group.as_ref(),
            self.mode.as_ref(),
        )?;
        if let Some(mode) = &self.mode
            && parse_mode(mode)? & 0o022 != 0
        {
            bail!("with mode {mode:?} others could change what the system runs");
        }
        if self.ensure == Ensure::Absent {
            if self.command.is_some()
                || self.schedule.is_some()
                || self.user.is_some()
                || self.persistent
                || self.timeout.is_some()
            {
                bail!("only name can be set with ensure = \"absent\"");
            }
            return Ok(());
        }
        let command = self.command.as_deref().context("command is required")?;
        if command.trim().is_empty() {
            bail!("command must not be empty");
        }
        if command.len() > MAX_COMMAND {
            bail!("command is too long for the system; put it in a script");
        }
        if command.contains(|c: char| c.is_control() && c != '\n' && c != '\t') {
            bail!("command must not contain control characters");
        }
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        if schedule.trim().is_empty() || schedule.contains(char::is_control) {
            bail!("schedule must be one line, such as \"daily\"");
        }
        self.timeout.as_deref().map_or(Ok(()), check_span)?;
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        if ctx.secret {
            bail!(
                "every user can read a timer's command, so it must not hold a secret; let the \
                 command read it from a File"
            );
        }
        self.check_units()?;
        if self.ensure == Ensure::Present {
            self.check_schedule()?;
            ctx.need(need_user(self.user()))?;
        }

        let mut changes = vec![];
        let there = self.path("timer").exists();
        match (there, self.ensure) {
            (false, Ensure::Present) => changes.push(Change::new("ensure", "absent", "present")),
            (true, Ensure::Absent) => changes.push(Change::new("ensure", "present", "absent")),
            _ => {}
        }
        let overrides = [self.overrides("service")?, self.overrides("timer")?];
        for file in self.files()?.iter().chain(overrides.iter().flatten()) {
            changes.extend(file.check_as_item(ctx)?);
        }
        let (stale, enabled, active) = self.status()?;
        if stale {
            changes.push(Change::new("daemon-reload", "needed", "done"));
        }
        let wanted = self.ensure == Ensure::Present;
        let enabled = match wanted {
            true => enabled,
            false => fs::symlink_metadata(self.link()).is_ok(),
        };
        if enabled != wanted {
            changes.push(Change::new("enable", enabled, wanted));
        }
        if active != wanted {
            changes.push(Change::new("active", active, wanted));
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let ctx = &ctx.quiet();
        let unit = format!("{}.timer", self.name);
        if self.ensure == Ensure::Absent {
            let (.., active) = self.status()?;
            if active {
                systemctl(&["stop", "--", &unit])?;
            }
            // `systemctl disable` fails if the file of the timer is gone. And with the stamp of
            // systemd, a timer of this name would run at once if it is declared again later.
            for path in [self.link(), self.stamp()] {
                if fs::symlink_metadata(&path).is_ok() {
                    fs::remove_file(&path)
                        .with_context(|| format!("removing {}", path.display()))?;
                }
            }
            for file in self.files()? {
                file.converge(ctx)?;
            }
            systemctl(&["daemon-reload"])?;
            // Or a job that failed the last time would stay in the list of failed units.
            let service = format!("{}.service", self.name);
            let _ = systemctl(&["reset-failed", "--", &unit, &service]);
            return Ok(());
        }
        let files = self.files()?;
        let [_, timer] = &files;
        let schedules = self.overrides("timer")?;
        if timer.path.exists() && (!schedules.is_empty() || !timer.check(ctx)?.is_empty()) {
            // systemd counts from the last time that it ran. Without this, a new schedule with a time that
            // has passed today would run at once.
            systemctl(&["disable", "--now", "--", &unit])?;
            if let Ok(stamp) = fs::File::open(self.stamp()) {
                let now = FileTimes::new().set_modified(SystemTime::now());
                stamp
                    .set_times(now)
                    .context("noting the time of the change")?;
            }
        }
        for file in files
            .iter()
            .chain(&self.overrides("service")?)
            .chain(&schedules)
        {
            file.converge(ctx)?;
        }
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--", &unit])?;
        // Starting one that is active would leave it waiting for the old schedule.
        systemctl(&["restart", "--", &unit])?;
        Ok(())
    }

    fn check_action(&self, _ctx: &Context, _action: &str) -> Result<Vec<Change>> {
        if self.ensure == Ensure::Absent {
            bail!("the timer is absent, so it cannot run");
        }
        Ok(vec![Change::new("command", "pending", "run")])
    }

    fn apply_action(&self, _action: &str, _changes: &[Change]) -> Result<()> {
        let unit = format!("{}.service", self.name);
        // Starting it now would only wait for a run that began before whatever has changed.
        let state = ["show", "--property=ActiveState", "--", &unit];
        while systemctl(&state)?.contains("=activating") {
            command::pause(Duration::from_millis(500))?;
        }
        let mut start = tool("systemctl");
        if let Err(e) = command::run_ok(start.args(["start", "--", &unit]), None) {
            return Err(explained(e.to_string(), &unit));
        }
        Ok(())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(TimerHandle {
            name: self.name.clone(),
            ensure: ensure_of(self.path("timer").exists()),
            path: self.path("timer").display().to_string(),
            next: Asked::default(),
            last: Asked::default(),
            run: Action,
        })
    }

    fn read(&self, property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        if !self.path("timer").exists() {
            return Ok(Value::Null);
        }
        let known_as = match property {
            "next" => "NextElapseUSecRealtime",
            _ => "LastTriggerUSec",
        };
        Ok(moment(&format!("{}.timer", self.name), known_as)?.into())
    }

    fn stays(property: &str, _change: &Change) -> bool {
        ["last", "ensure"].contains(&property)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::common::example;
    use super::*;

    fn timer(parameters: Value) -> Result<Timer> {
        example(json!({ "name": "x" }), parameters)
    }

    #[test]
    fn knows_what_an_edit_changes() {
        let keys = DECLARED[0].1;
        assert!(sets("[Service]\n ExecStart = /bin/x\n", keys));
        assert!(sets("User=blackbeard", keys));
        assert!(!sets(
            "[Service]\n#User=blackbeard\nNice=5\nExecStartPre=/x\n",
            keys
        ));
    }

    #[test]
    fn checks_time_limits() {
        for good in ["90", "1h", "1h 30min", "1.5h", "2 days"] {
            check_span(good).unwrap();
        }
        for bad in [
            "",
            "0",
            "0s",
            "infinity",
            "1 fortnight",
            "1h\nUser=x",
            "-1h",
        ] {
            assert!(check_span(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn writes_units() {
        let fields = json!({ "command": "a", "schedule": "daily", "persistent": true });
        let daily = timer(fields).unwrap();
        let service = daily.service_text().unwrap();
        assert!(service.contains("\nUser=root\n"), "{service}");
        assert!(service.ends_with("\nExecStart=/bin/sh -c -- \"a\"\n"));
        let text = daily.timer_text().unwrap();
        assert!(text.contains("\nOnCalendar=daily\nAccuracySec=1s\nPersistent=yes\n"));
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
