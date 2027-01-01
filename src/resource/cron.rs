//! Commands run on a schedule, by cron.

use std::fs::{self, FileTimes};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    Ensure, MANAGED, Owner, PATH, check_name, need_user, parse_mode, refuse_foreign, supported,
};
use super::file::File;
use super::package::Provider;
use super::{Context, Resource};
use crate::command;
use crate::report::Change;

/// A command that cron runs on a schedule.
///
/// This writes `/etc/cron.d/<name>`, so it does not show in `crontab -l`. The command runs with
/// `/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. cron emails what it prints to that
/// user, or drops it if the system cannot send email. [`Timer`](timer.md) keeps it in the
/// journal instead, and can be run at any time.
///
/// cron must be installed and running. The package is `cron` on Debian and Ubuntu, and
/// `cronie` on RHEL, where the service is `crond`. Declare its `Service` too. Without cron, this fails. If cron
/// is there but not running, Caravel gives a warning, but not in the run that creates or changes the job, as the `Service` may
/// be declared further on.
///
/// The command is one line. Every user of the system can see it while it runs, so one that holds
/// a secret is an error. For anything longer or secret, run a script that a `File` puts in
/// place. On Debian and Ubuntu, a command over 990 bytes or with `\\` in it is an error too, as
/// their cron would ignore or change it.
///
/// ```lua
/// caravel.core.Cron{
///   name     = "clean-cache",
///   command  = "find /var/cache/app -type f -mtime +7 -delete",
///   schedule = "0 3 * * sun",
///   user     = "app",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Cron {
    /// Short name, used for the file: letters, digits, `-` and `_`, as cron ignores others. It begins
    /// with a letter or digit, and has at most 200 characters.
    pub name: String,
    /// Whether it should be there. Defaults to `"present"`. A file of that name that is not from Caravel
    /// is an error in both cases: use [`File`](file.md) to remove it.
    #[serde(default)]
    pub ensure: Ensure,
    /// The shell command. `%` needs no backslash, unlike in a crontab. Required unless
    /// `ensure = "absent"`.
    pub command: Option<String>,
    /// When to run: minute, hour, day of the month, month and day of the week, such as
    /// `"*/15 * * * *"` for every 15 minutes. Or one of `"@hourly"`, `"@daily"`, `"@weekly"`,
    /// `"@monthly"`, `"@yearly"` and `"@reboot"`. If both days are set, it runs on either.
    /// A range must not go backward: `"22-23,0-6"` for the night, and `"mon-7"` from Monday to Sunday.
    /// `"*/90"` in the minutes only runs at minute 0, and `"0 3 31 2 *"` never. On RHEL, `"0~30"`
    /// is a random minute. Required unless `ensure = "absent"`.
    pub schedule: Option<String>,
    /// User to run the command as. Defaults to `"root"`.
    pub user: Option<String>,
    /// Group of the file. Left alone if not set. The owner is always root, as cron ignores
    /// files of others.
    pub group: Option<Owner>,
    /// Octal mode of the file. Defaults to `"0644"`. cron ignores a file that others can write
    /// or that is executable, so those are errors.
    pub mode: Option<String>,
}

/// What a `Cron` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct CronHandle {
    /// The name as declared.
    name: String,
    /// The file that holds the job.
    path: String,
}

/// Debian's cron ignores a job with a command of 1,000 bytes or more.
const MAX_COMMAND: usize = 990;

const WORDS: [&str; 8] = [
    "@hourly",
    "@daily",
    "@midnight",
    "@weekly",
    "@monthly",
    "@yearly",
    "@annually",
    "@reboot",
];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// One of the five parts of a schedule.
struct Field {
    what: &'static str,
    first: u32,
    last: u32,
    /// The names it can have instead of numbers, from `first` on.
    names: &'static [&'static str],
}

const FIELDS: [Field; 5] = [
    Field {
        what: "minute",
        first: 0,
        last: 59,
        names: &[],
    },
    Field {
        what: "hour",
        first: 0,
        last: 23,
        names: &[],
    },
    Field {
        what: "day of the month",
        first: 1,
        last: 31,
        names: &[],
    },
    Field {
        what: "month",
        first: 1,
        last: 12,
        names: &MONTHS,
    },
    Field {
        what: "day of the week",
        first: 0,
        last: 7,
        names: &DAYS,
    },
];

impl Field {
    fn number(&self, text: &str) -> Result<u32> {
        let name = text.to_ascii_lowercase();
        let named = (self.first..).zip(self.names).find(|(_, n)| **n == name);
        let number = match named {
            Some((number, _)) => Some(number),
            None if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().ok(),
            None => None,
        };
        number
            .filter(|n| (self.first..=self.last).contains(n))
            .with_context(|| format!("{text:?} is not a valid {}", self.what))
    }

    /// Check one of the values between commas, such as `9-17/2`.
    fn check(&self, value: &str) -> Result<()> {
        let (range, step) = match value.split_once('/') {
            Some((range, step)) => (range, Some(step)),
            None => (value, None),
        };
        if let Some(step) = step
            && !step.parse::<u32>().is_ok_and(|n| n > 0)
        {
            bail!("the step in {value:?} is not a number above 0");
        }
        if range == "*" {
            return Ok(());
        }
        if let Some((from, to)) = range.split_once('~') {
            for end in [from, to].into_iter().filter(|end| !end.is_empty()) {
                self.number(end)?;
            }
            return Ok(());
        }
        let Some((from, to)) = range.split_once('-') else {
            self.number(range)?;
            if step.is_some() {
                bail!(
                    "a step needs a range, as in \"{range}-{}/2\", got {value:?}",
                    self.last
                );
            }
            return Ok(());
        };
        if self.number(from)? > self.number(to)? {
            // Such as 22-6 or mon-sun. Newer versions of cronie do take a Sunday at the end.
            bail!(
                "{value:?} goes backward, and most versions of cron never run that; write two \
                 ranges, such as \"22-23,0-6\", or 7 for a Sunday at the end, as in \"mon-7\""
            );
        }
        Ok(())
    }
}

/// Refuse a schedule that would never run, or at another time than it says. cron does not report most of
/// them: that of Debian ignores what follows a number, and takes `mon#2` as every Monday.
fn check_schedule(schedule: &str) -> Result<()> {
    if schedule.contains(|c: char| c.is_control() && c != '\t') {
        bail!("schedule must be one line");
    }
    let parts: Vec<&str> = schedule
        .split([' ', '\t'])
        .filter(|f| !f.is_empty())
        .collect();
    if let [word] = parts[..]
        && word.starts_with('@')
    {
        if !WORDS.contains(&word) {
            bail!("cron does not know {word:?}; it knows {}", WORDS.join(", "));
        }
        return Ok(());
    }
    // With any other number, cron would take part of the schedule for the user or the command.
    if parts.len() != FIELDS.len() {
        bail!(
            "schedule needs five fields, such as \"0 3 * * *\", or a word such as \"@daily\"; \
             got {schedule:?}"
        );
    }
    for (part, field) in parts.iter().zip(FIELDS) {
        for value in part.split(',') {
            field
                .check(value)
                .with_context(|| format!("schedule {schedule:?}"))?;
        }
    }
    Ok(())
}

/// Debian's cron only looks at `/etc/cron.d` if its time is another than before, in whole seconds, and the
/// same goes for each file. So no two changes may share a second, or it can miss the later one.
fn make_noticed(file: &Path, before: SystemTime) -> Result<()> {
    let folder = file.parent().context("no folder")?;
    let time = SystemTime::now().max(before + Duration::from_secs(1));
    for path in [file, folder] {
        match fs::File::open(path) {
            Ok(open) => open
                .set_times(FileTimes::new().set_modified(time))
                .with_context(|| format!("setting the time of {}", path.display()))?,
            // It was removed.
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
        }
    }
    Ok(())
}

/// Whether some cron is running. One that was started just now can still have another name.
fn is_running() -> Result<bool> {
    if has_process()? {
        return Ok(true);
    }
    command::pause(Duration::from_millis(500))?;
    has_process()
}

fn has_process() -> Result<bool> {
    for entry in fs::read_dir("/proc").context("reading /proc")? {
        let name = fs::read_to_string(entry?.path().join("comm")).unwrap_or_default();
        if ["cron", "crond"].contains(&name.trim()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The command as cron wants it. `%` would start its input, and `\%` is a plain one.
fn escape(command: &str) -> Result<String> {
    if command.trim().is_empty() {
        bail!("command must not be empty");
    }
    if command.starts_with('-') {
        bail!("command must not begin with -, as the shell would take it for an option");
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
fn check_debian(escaped: &str, schedule: &str) -> Result<()> {
    if schedule.contains('~') {
        bail!("cron on this system does not know ~ in a schedule");
    }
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
            "{MANAGED}SHELL=/bin/sh\nPATH={PATH}\nLANG=C.UTF-8\n{schedule} {} {command}\n",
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
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = CronHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => vec![self.path()],
        }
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
                let command = escape(self.command.as_deref().unwrap_or_default())?;
                check_debian(&command, self.schedule.as_deref().unwrap_or_default())?;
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
            ctx.need(need_user(self.user()))?;
        }
        // Such as RHEL's 0hourly, which runs everything in /etc/cron.hourly.
        refuse_foreign(&self.path(), "choose another name, or remove it with File")?;
        let changes = self.file()?.check(ctx)?;
        // Not of a new job, as the Service often comes further on.
        if self.ensure == Ensure::Present && changes.is_empty() && !is_running()? {
            ctx.warn(format!(
                "cron is not running, so {} does not run; declare its Service",
                self.name
            ));
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let path = self.path();
        let time = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).ok();
        let before = path
            .parent()
            .and_then(time)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        // cron notices by itself, within a minute.
        self.file()?.converge(&ctx.quiet())?;
        make_noticed(&path, before)?;
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        Ok(self.path().exists())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(CronHandle {
            name: self.name.clone(),
            path: self.path().display().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn schedules() {
        for good in [
            "0 3 * * 0",
            "5  4 * dec 7",
            "0,30 9-17 1-31/2 jan-jun MON-fri",
            "@daily",
            "* *\t* * 1-7",
            "* * * * mon-7",
            "*/5,7 0-6/2,22-23 * * *",
            // Only some versions of cron know this.
            "0~30 ~5 * * *",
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
            "@dialy",
            "@DAILY",
            "#* * * * *",
            "A=b * * * *",
            "* 22-6 * * *",
            "* * * * mon-sun",
            "\"0 3 * * *\"",
            "* * * * mon#2",
            "* * * * monday",
            "jan * * * *",
            "5.5 * * * *",
            "5/10 * * * *",
            "*/0 * * * *",
            "0-70 * * * *",
            "-5 * * * *",
            "+5 * * * *",
            "1,,2 * * * *",
            "1,99 * * * *",
        ] {
            assert!(check_schedule(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn commands() {
        assert_eq!(escape(r"date +%F '\d'").unwrap(), r"date +\%F '\d'");
        for bad in [" ", "a\nb", r"date +\%F", "-x"] {
            assert!(escape(bad).is_err(), "{bad}");
        }
        assert!(check_debian(&"x".repeat(990), "@daily").is_ok());
        for bad in [r"a\\b", &"x".repeat(991)] {
            assert!(escape(bad).is_ok());
            assert!(check_debian(bad, "@daily").is_err(), "{bad}");
        }
        assert!(check_debian("a", "0~5 * * * *").is_err());
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let valid = json!({ "name": "x", "command": "a", "schedule": "@daily" });
        for (key, value) in [
            ("name", json!("a.b")),
            ("name", json!("n".repeat(201))),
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
