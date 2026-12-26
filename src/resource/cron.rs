//! Commands run on a schedule, by cron.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::common::{Ensure, PATH, check_name, find_user, parse_mode, supported};
use super::file::File;
use super::package::Provider;
use super::{Context, Resource, State};
use crate::place::Place;
use crate::report::Change;

/// A command that cron runs on a schedule.
///
/// This writes `/etc/cron.d/<name>`, so it does not show in `crontab -l`. The command runs with
/// `/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. cron emails what it prints to that
/// user, or drops it if the system cannot send email. [`Timer`](timer.md) keeps it in the
/// journal instead, and can be run at any time.
///
/// cron must be installed and running. The package is `cron` on Debian and Ubuntu, and
/// `cronie` on RHEL, where the service is `crond`.
///
/// The command is one line. Every user of the system can see it while it runs, so one that holds
/// a secret is an error. For anything longer or secret, run a script that a `File` puts in
/// place. On Debian and Ubuntu, a command over 990 bytes or with `\\` in it is an error too, as
/// their cron would ignore or change it.
///
/// ```lua
/// caravel.core.Cron{
///   name = "clean-cache",
///   command = "find /var/cache/app -type f -mtime +7 -delete",
///   schedule = "0 3 * * sun",
///   user = "app",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Cron {
    /// Short name, used for the file: letters, digits, `-` and `_`, as cron ignores others.
    pub name: String,
    /// Whether it should be there. Defaults to `"present"`.
    #[serde(default)]
    pub ensure: Ensure,
    /// The shell command. `%` needs no backslash, unlike in a crontab. Required unless
    /// `ensure = "absent"`.
    pub command: Option<String>,
    /// When to run: minute, hour, day of the month, month and day of the week, such as
    /// `"*/15 * * * *"` for every 15 minutes. Or one of `"@hourly"`, `"@daily"`, `"@weekly"`,
    /// `"@monthly"`, `"@yearly"` and `"@reboot"`. If both days are set, it runs on either.
    /// Anything else the installed cron understands works too, but cron only logs a schedule that
    /// it does not. Required unless `ensure = "absent"`.
    pub schedule: Option<String>,
    /// User to run the command as. Defaults to `"root"`.
    pub user: Option<String>,
    /// Group of the file. Left alone if not set. The owner is always root, as cron ignores
    /// files of others.
    pub group: Option<String>,
    /// Octal mode of the file. Defaults to `"0644"`. cron ignores a file that others can write
    /// or that is executable, so those are errors.
    pub mode: Option<String>,
}

/// What a `Cron` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct CronHandle {
    /// The name as declared.
    name: String,
    /// The file that holds the job.
    path: String,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

const HEADER: &str = "# Managed by Caravel.\n";
/// Debian's cron ignores a job with a command of 1,000 bytes or more.
const MAX_COMMAND: usize = 990;

/// Check what every version of cron agrees on. The rest is up to the installed one, as newer
/// versions accept more.
fn check_schedule(schedule: &str) -> Result<()> {
    if schedule.contains(|c: char| c.is_control()) {
        bail!("schedule must be one line");
    }
    let fields: Vec<&str> = schedule.split(' ').filter(|f| !f.is_empty()).collect();
    if let [word] = fields[..]
        && word.starts_with('@')
    {
        return Ok(());
    }
    let limits = [
        ("minute", 0..=59),
        ("hour", 0..=23),
        ("day of the month", 1..=31),
        ("month", 1..=12),
        ("day of the week", 0..=7),
    ];
    // With any other number, cron would take part of the schedule for the user or the command.
    if fields.len() != limits.len() {
        bail!(
            "schedule needs five fields, such as \"0 3 * * *\", or a word such as \"@daily\"; \
             got {schedule:?}"
        );
    }
    for (field, (what, limit)) in fields.iter().zip(limits) {
        if field.parse::<u32>().is_ok_and(|n| !limit.contains(&n)) {
            bail!("{field} is not a valid {what} in the schedule {schedule:?}");
        }
    }
    Ok(())
}

/// The command as cron wants it. `%` would start its input, and `\%` is a plain one.
fn escape(command: &str) -> Result<String> {
    if command.trim().is_empty() {
        bail!("command must not be empty");
    }
    if command.contains(|c: char| c.is_control() && c != '\t') {
        bail!("cron runs a single line; put a longer command in a script");
    }
    if command.contains("\\%") {
        bail!("write % without a backslash in command; Caravel adds the one that cron needs");
    }
    Ok(command.replace('%', "\\%"))
}

/// Refuse what Debian's cron would change or ignore without an error.
fn check_debian(escaped: &str) -> Result<()> {
    if escaped.contains("\\\\") {
        bail!("cron on this system turns \\\\ into \\; put the command in a script");
    }
    if escaped.len() > MAX_COMMAND {
        bail!("cron on this system ignores commands over {MAX_COMMAND} bytes; put it in a script");
    }
    Ok(())
}

impl Cron {
    fn path(&self) -> PathBuf {
        Path::new("/etc/cron.d").join(&self.name)
    }

    fn user(&self) -> &str {
        self.user.as_deref().unwrap_or("root")
    }

    fn file(&self) -> Result<File> {
        if self.ensure == Ensure::Absent {
            return Ok(File::absent(self.path()));
        }
        let schedule = self.schedule.as_deref().context("schedule is required")?;
        let command = escape(self.command.as_deref().context("command is required")?)?;
        let content = format!(
            "{HEADER}SHELL=/bin/sh\nPATH={PATH}\nLANG=C.UTF-8\n{schedule} {} {command}\n",
            self.user()
        );
        Ok(File {
            path: self.path(),
            content: Some(content),
            owner: Some("root".into()),
            group: self.group.clone(),
            mode: Some(self.mode.clone().unwrap_or_else(|| "0644".into())),
            ..File::default()
        })
    }
}

impl Resource for Cron {
    const TYPE: &'static str = "Cron";
    type Handle = CronHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        check_name(&self.name, "-_")?;
        if self.ensure == Ensure::Absent {
            if self.command.is_some()
                || self.schedule.is_some()
                || self.user.is_some()
                || self.group.is_some()
                || self.mode.is_some()
            {
                bail!("only name can be set with ensure = \"absent\"");
            }
            return Ok(());
        }
        escape(self.command.as_deref().context("command is required")?)?;
        check_schedule(self.schedule.as_deref().context("schedule is required")?)?;
        if let Some(mode) = &self.mode
            && parse_mode(mode)? & 0o7533 != 0o400
        {
            bail!("cron ignores a file with mode {mode:?}; use \"0644\", \"0640\" or \"0600\"");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported("Cron")?;
        if ctx.secret {
            bail!(
                "every user can see a cron command while it runs, so it must not hold a secret; \
                 let the command read it from a File"
            );
        }
        if self.ensure == Ensure::Present {
            let provider = Provider::detect()?;
            if matches!(provider, Provider::Apt) {
                check_debian(&escape(self.command.as_deref().unwrap_or_default())?)?;
            }
            let installed = ["/usr/sbin/cron", "/usr/sbin/crond"]
                .iter()
                .any(|p| Path::new(p).exists());
            if !installed && !ctx.may_be_supplied() {
                let package = match provider {
                    Provider::Apt => "cron",
                    Provider::Dnf => "cronie",
                };
                bail!("cron is not installed; declare the package {package:?} first");
            }
            if find_user(self.user())?.is_none() && !ctx.may_be_supplied() {
                bail!("user {:?} does not exist", self.user());
            }
            // Such as RHEL's 0hourly, which runs everything in /etc/cron.hourly.
            if let Some((_, content)) = Place::find(&self.path())?.read()?
                && !content.starts_with(HEADER.as_bytes())
            {
                bail!(
                    "{} exists and is not from Caravel; choose another name, or remove it",
                    self.path().display()
                );
            }
        }
        self.file()?.check(ctx)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        // cron notices by itself, within a minute.
        self.file()?.converge(&ctx.quiet())?;
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        Ok(State::from_iter([
            ("name".to_string(), json!(self.name)),
            ("path".to_string(), json!(self.path())),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn schedules() {
        for good in [
            "0 3 * * 0",
            "5  4 * dec 7",
            "0,30 9-17 1-31/2 jan-jun MON-fri",
            "@daily",
            // Only some versions of cron know these.
            "0~30 3 * * mon-sun",
            "@every_minute",
        ] {
            assert!(check_schedule(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "daily",
            "@daily x",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "* * * * *\n* * * * *",
        ] {
            assert!(check_schedule(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn commands() {
        assert_eq!(escape(r"date +%F '\d'").unwrap(), r"date +\%F '\d'");
        for bad in [" ", "a\nb", r"date +\%F"] {
            assert!(escape(bad).is_err(), "{bad}");
        }
        assert!(check_debian(&"x".repeat(990)).is_ok());
        for bad in [r"a\\b", &"x".repeat(991)] {
            assert!(escape(bad).is_ok());
            assert!(check_debian(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let valid = json!({ "name": "x", "command": "a", "schedule": "@daily" });
        for (key, value) in [
            ("name", json!("a.b")),
            ("name", json!("../x")),
            ("mode", json!("0755")),
            ("mode", json!("0664")),
            ("mode", json!("0200")),
            ("command", Value::Null),
            ("schedule", Value::Null),
            ("ensure", json!("absent")),
        ] {
            let mut all = valid.clone();
            all[key] = value.clone();
            let cron: Cron = serde_json::from_value(all).unwrap();
            assert!(cron.validate().is_err(), "{key} = {value}");
        }
        let cron: Cron = serde_json::from_value(valid).unwrap();
        cron.validate().unwrap();
        let content = cron.file().unwrap().content.unwrap();
        assert!(content.ends_with("\n@daily root a\n"), "{content}");
    }
}
