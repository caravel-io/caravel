use std::cell::OnceCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::PrimitiveDateTime;
use time::macros::format_description;

use super::common::tool;
use super::{Action, Asked, Context, Resource};
use crate::command;
use crate::report::{Change, Explained};

const TIMEOUT: Option<Duration> = Some(Duration::from_secs(300));
/// How long a service must stay up after starting.
const SETTLE: Duration = Duration::from_secs(1);

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    Running,
    Stopped,
    Restarted,
    Reloaded,
}

impl Ensure {
    /// What it asks for on every run.
    fn action(self) -> Option<&'static str> {
        match self {
            Self::Restarted => Some("restart"),
            Self::Reloaded => Some("reload"),
            Self::Running | Self::Stopped => None,
        }
    }
}

/// The states of a unit file in which `systemctl enable` does something. "linked" is a link to a file elsewhere.
const CAN_ENABLE: [&str; 5] = [
    "enabled",
    "enabled-runtime",
    "disabled",
    "linked",
    "linked-runtime",
];

fn change(action: &str) -> Change {
    Change::new(action.to_string(), "running", done(action))
}

fn done(action: &str) -> &'static str {
    if action == "restart" {
        "restarted"
    } else {
        "reloaded"
    }
}

/// A systemd service. Nothing is enforced unless a setting asks for it.
///
/// After starting, restarting or reloading, the service must still be running a second
/// later. An edited unit file or drop-in is reloaded (`daemon-reload`) first. The methods `restart` and
/// `reload`, `restart_if` and `reload_if` never start a stopped service: use `ensure = "running"` for that.
/// A restart does start one that has failed, as an earlier restart may be what broke it.
/// If a run restarts the service that it is part of, such as `caravel-agent`, that ends the run, and the
/// next one does the rest.
///
/// ```lua
/// local conf = caravel.core.File{
///   path    = "/etc/nginx/conf.d/status.conf",
///   content = "server { listen 8080; }\n",
/// }
///
/// caravel.core.Service{
///   name      = "nginx",
///   ensure    = "running",
///   enable    = true,
///   reload_if = { conf.changed },
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// The unit, such as `"nginx"`. For a template unit name an instance, such as
    /// `"getty@tty2"`.
    pub name: String,
    /// `"running"` or `"stopped"`. Left alone if omitted. `"restarted"` and `"reloaded"` do that on
    /// every run, and start the service if it is not running. They are for a manifest that is applied by
    /// hand, as the agent would do it each time. A service that does not exist counts as stopped.
    pub ensure: Option<Ensure>,
    /// Start at boot. Left alone if omitted.
    pub enable: Option<bool>,
    /// Reload if any is true, such as `{ conf.changed }`, unless this declaration is what starts the
    /// service. If a run stops before it gets here, the next one makes up for it.
    pub reload_if: Option<Vec<bool>>,
    /// Restart if any is true, in the same way. Wins over `reload_if`.
    pub restart_if: Option<Vec<bool>>,
    /// The unit's own name, which differs if `name` is an alias. Resolved once, because
    /// disabling a unit removes its aliases.
    #[serde(skip)]
    id: OnceCell<String>,
}

/// What a `Service` declaration returns.
#[derive(Serialize, JsonSchema, Default)]
pub struct ServiceHandle {
    /// The name as declared.
    name: String,
    /// `"running"` or `"stopped"`; `nil` if the unit does not exist.
    ensure: Option<String>,
    /// Whether it starts at boot.
    enable: Option<bool>,
    /// Whether the unit is masked.
    masked: Option<bool>,
    /// Process ID of the main process, if running.
    pid: Option<u32>,
    /// The unit's description.
    description: Option<String>,
    /// When it started, in seconds since 1970, to compare with `os.time()`; `nil` if it does not run.
    since: Asked<i64>,
    /// Restart now; as an `on_change` value, at the end of the run.
    restart: Action,
    /// Reload now; as an `on_change` value, at the end of the run.
    reload: Action,
}

struct Unit {
    id: String,
    exists: bool,
    /// systemd cannot read its file.
    broken: bool,
    masked: bool,
    /// systemd's ActiveState: "active", "inactive", "activating", "failed", ...
    active_state: String,
    /// It is coming up, and not waiting to be restarted after it failed.
    starting: bool,
    /// What `systemctl is-enabled` says: "enabled", "disabled", "static", ...
    file_state: String,
    /// Runs once and exits, so it is never left "active".
    transient: bool,
    stale: bool,
    restarts: u32,
    can_reload: bool,
    pid: u32,
    description: String,
}

impl Unit {
    fn active(&self) -> bool {
        matches!(self.active_state.as_str(), "active" | "reloading")
    }

    /// Not at rest: running, starting, or waiting to be restarted.
    fn busy(&self) -> bool {
        !matches!(self.active_state.as_str(), "inactive" | "failed")
    }

    /// Whether `restart` or `reload` would do something, as neither starts a stopped service.
    fn takes(&self, action: &str) -> bool {
        if action == "restart" {
            self.busy() || self.active_state == "failed"
        } else {
            // One that is starting may have read its configuration already.
            self.active() || self.starting
        }
    }

    /// Why nothing can be done with it, if it is missing or masked.
    fn problem(&self) -> &'static str {
        if self.exists { "masked" } else { "not found" }
    }
}

pub(super) fn systemctl(args: &[&str]) -> Result<String> {
    let out = command::run_ok(tool("systemctl").args(args), TIMEOUT)?;
    Ok(out.stdout)
}

/// A time that systemd knows of a unit, such as `ActiveEnterTimestamp`, in seconds since 1970.
pub(super) fn moment(unit: &str, property: &str) -> Result<Option<i64>> {
    let property = format!("--property={property}");
    let mut show = tool("systemctl");
    show.args(["show", &property, "--value", "--", unit]);
    // It has no option for this in RHEL 8.
    show.env("TZ", "UTC");
    let shown = command::run_ok(&mut show, TIMEOUT)?.stdout;
    Ok(parse_moment(shown.trim()))
}

/// Read a time such as `Wed 2026-12-30 17:54:45 UTC`. Without one, systemd shows nothing or `n/a`.
fn parse_moment(text: &str) -> Option<i64> {
    let (_, text) = text.strip_suffix(" UTC")?.split_once(' ')?;
    let form = format_description!("[year]-[month]-[day] [hour]:[minute]:[second]");
    let read = PrimitiveDateTime::parse(text, form).ok()?;
    Some(read.assume_utc().unix_timestamp())
}

fn parse_unit(show: &str) -> Unit {
    let field = |key: &str| {
        show.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_default()
    };
    Unit {
        id: field("Id").to_string(),
        exists: field("LoadState") != "not-found",
        broken: matches!(field("LoadState"), "bad-setting" | "error"),
        masked: field("LoadState") == "masked" || field("UnitFileState").starts_with("masked"),
        active_state: field("ActiveState").to_string(),
        starting: field("ActiveState") == "activating" && field("SubState") != "auto-restart",
        file_state: field("UnitFileState").to_string(),
        transient: field("Type") == "oneshot" && field("RemainAfterExit") != "yes",
        // See `is_stale`.
        stale: false,
        restarts: field("NRestarts").parse().unwrap_or(0),
        can_reload: field("CanReload") == "yes",
        pid: field("MainPID").parse().unwrap_or(0),
        description: field("Description").to_string(),
    }
}

/// Whether systemd has yet to read the files of a unit again. `show` has the output of `systemctl show` with [`STALE`].
pub(super) fn is_stale(id: &str, show: &str) -> bool {
    let is = |line: &str| show.lines().any(|l| l == line);
    // There is nothing to load for one that is gone.
    !is("LoadState=not-found")
        && (is("NeedDaemonReload=yes") || has_new_drop_in(id, show) || is_replaced(id, show))
}

/// The properties that [`is_stale`] looks at.
pub(super) const STALE: &str = "LoadState,NeedDaemonReload,DropInPaths,FragmentPath";

/// Whether there is a drop-in that systemd has not loaded, by the output of `systemctl show`. Versions 249 to 255
/// do not say it for the first one of a unit.
fn has_new_drop_in(id: &str, show: &str) -> bool {
    let loaded = show.lines().find_map(|l| l.strip_prefix("DropInPaths="));
    let loaded = loaded.unwrap_or_default();
    ["/etc/systemd/system", "/run/systemd/system"]
        .iter()
        .filter_map(|units| fs::read_dir(format!("{units}/{id}.d")).ok())
        .flat_map(|files| files.flatten())
        .map(|file| file.path())
        // An empty file or a link to /dev/null turns off one of a package.
        .filter(|path| path.extension().is_some_and(|e| e == "conf"))
        .filter(|path| fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0))
        .any(|path| !loaded.contains(&*path.to_string_lossy()))
}

/// Whether an administrator now has a unit file over that of a package, which systemd does not say either.
fn is_replaced(id: &str, show: &str) -> bool {
    let loaded = show.lines().find_map(|l| l.strip_prefix("FragmentPath="));
    // Without one, it is made by a program, or `systemctl set-property`.
    let Some(loaded) = loaded.filter(|l| !l.is_empty() && !l.contains(".control/")) else {
        return false;
    };
    // `getty@.service` for `getty@tty2.service`
    let template = id.split_once('@').and_then(|(name, rest)| {
        let (_, kind) = rest.rsplit_once('.')?;
        Some(format!("{name}@.{kind}"))
    });
    let names: Vec<&str> = [Some(id), template.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    // In the order in which they win.
    let folders = ["/etc", "/run", "/usr/local/lib", "/usr/lib"];
    let found = names.iter().find_map(|name| {
        let paths = folders
            .iter()
            .map(|f| PathBuf::from(format!("{f}/systemd/system/{name}")));
        paths.into_iter().find(|p| p.exists())
    });
    let real = |path: &Path| fs::canonicalize(path).ok();
    found.is_some_and(|found| real(&found) != real(Path::new(loaded)))
}

/// Whether Caravel runs as a part of this unit, as with `caravel-agent`.
fn is_own(id: &str) -> bool {
    let cgroups = fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    cgroups
        .lines()
        .any(|line| line.split('/').any(|part| part == id))
}

/// An error with the last log lines of a unit, to explain why it did not start.
pub(super) fn explained(error: String, name: &str) -> anyhow::Error {
    let details = journal(name);
    Explained { error, details }.into()
}

fn journal(name: &str) -> String {
    let unit = format!("--unit={name}");
    command::run(
        tool("journalctl").args([&unit, "--lines=10", "--no-pager", "--quiet"]),
        TIMEOUT,
    )
    .map(|out| out.explain())
    .unwrap_or_default()
}

/// Restart the unit that this run is a part of, without waiting: that ends the run. It has to end as done, or
/// the next one would do it again, and so on.
fn restart_self(name: &str) -> Result<()> {
    let asked = command::to_the_end(|| systemctl(&["--no-block", "try-restart", "--", name]));
    if let Err(error) = asked {
        // It can be stopped along with everything else in the unit, after it has asked.
        let stopped = command::pause(SETTLE).is_err();
        if !stopped {
            return Err(error);
        }
    }
    Ok(())
}

impl Service {
    fn target(&self) -> &str {
        self.id.get().unwrap_or(&self.name)
    }

    /// Whether it has to run at the end.
    fn wants_running(&self) -> bool {
        self.ensure.is_some_and(|e| e != Ensure::Stopped)
    }

    fn unit(&self) -> Result<Unit> {
        let show = systemctl(&[
            "show",
            "--property=Id,LoadState,ActiveState,UnitFileState,Type,RemainAfterExit,NeedDaemonReload,DropInPaths,FragmentPath,SubState,NRestarts,CanReload,MainPID,Description",
            "--",
            self.target(),
        ])?;
        let mut unit = parse_unit(&show);
        if unit.exists && !unit.id.is_empty() {
            self.id.get_or_init(|| unit.id.clone());
        }
        unit.stale = is_stale(&unit.id, &show);
        if unit.exists {
            // `show` gives what systemd remembers. This looks at the disk, and knows SysV scripts. It
            // fails if the unit is not enabled.
            let mut ask = tool("systemctl");
            let out = command::run(ask.args(["is-enabled", "--", self.target()]), TIMEOUT)?;
            if let Some(state) = out.stdout.lines().last().filter(|s| !s.trim().is_empty()) {
                unit.file_state = state.trim().to_string();
            }
        }
        Ok(unit)
    }

    /// Refuse what the unit cannot do. While its file is newer than what systemd has loaded, that is not
    /// known yet: `apply` loads it, and then asks again.
    fn refuse(&self, unit: &Unit, action: Option<&str>) -> Result<()> {
        let name = &self.name;
        if unit.stale {
            return Ok(());
        }
        let wants_up = self.wants_running() || action.is_some();
        if unit.broken && (wants_up || self.enable == Some(true)) {
            bail!("systemd cannot use the unit file of {name:?}; run systemctl status {name}");
        }
        if self.ensure == Some(Ensure::Running) && unit.transient {
            bail!("{name:?} is a oneshot without RemainAfterExit, so it cannot be kept running");
        }
        let state = unit.file_state.as_str();
        if self.enable == Some(true) && !CAN_ENABLE.contains(&state) {
            if state == "static" {
                bail!("cannot enable {name:?}: its unit file has no [Install] section");
            }
            bail!("cannot enable {name:?}: its unit file state is {state:?}");
        }
        if action == Some("reload") && !unit.can_reload {
            bail!("{name:?} cannot be reloaded; use restart");
        }
        Ok(())
    }

    /// Run `start`, `try-restart` or `reload`, then make sure the unit stays up.
    fn bring_up(&self, mut verb: &str) -> Result<()> {
        let name = self.target();
        if verb != "reload" && self.unit()?.active_state == "failed" {
            // Or systemd refuses one that was repaired after it had failed too often.
            let _ = systemctl(&["reset-failed", "--", name]);
            verb = "start";
        }
        if verb == "try-restart" && is_own(name) {
            return restart_self(name);
        }
        if verb == "reload" && self.unit()?.starting {
            systemctl(&["start", "--", name])?; // waits until it is up
        }
        if let Err(e) = systemctl(&[verb, "--", name]) {
            return Err(explained(e.to_string(), name));
        }
        // Not always 0, such as when it was waiting for a restart already.
        let before = self.unit()?.restarts;
        command::pause(SETTLE)?;
        let unit = self.unit()?;
        if unit.transient && unit.active_state != "failed" {
            return Ok(()); // it ran
        }
        if !unit.active() || unit.restarts > before {
            let why = match unit.restarts > before {
                true => "it ends, and systemd starts it again".to_string(),
                false => format!("state {}", unit.active_state),
            };
            return Err(explained(
                format!("{name} did not stay running ({why})"),
                name,
            ));
        }
        Ok(())
    }
}

/// The methods, which are also what `restart_if` and `reload_if` can ask for.
const ACTIONS: [&str; 2] = ["restart", "reload"];

impl Resource for Service {
    const TYPE: &'static str = "Service";
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({}))
    }
    type Handle = ServiceHandle;

    fn check_params(params: &mlua::Table) -> Result<()> {
        for field in ["reload_if", "restart_if"] {
            let Ok(list) = params.raw_get::<mlua::Table>(field) else {
                continue;
            };
            if list
                .get::<mlua::Value>("changed")
                .is_ok_and(|v| !v.is_nil())
                || list
                    .sequence_values::<mlua::Value>()
                    .any(|v| matches!(v, Ok(mlua::Value::Table(_))))
            {
                bail!("{field} takes a list of booleans, not handles; use `handle.changed`");
            }
        }
        Ok(())
    }

    fn check_action(&self, ctx: &Context, action: &str) -> Result<Vec<Change>> {
        let unit = self.unit()?;
        if !unit.exists || unit.masked {
            if !ctx.may_be_supplied() {
                bail!("service {:?} is {}", self.name, unit.problem());
            }
            return Ok(vec![change(action)]);
        }
        // In check mode a start that has not happened yet still counts as running.
        let starting = ctx.check && self.wants_running();
        if !(unit.takes(action) || starting) {
            return Ok(vec![]);
        }
        self.refuse(&unit, Some(action))?;
        let mut changes = vec![change(action)];
        if unit.stale {
            changes.insert(0, Change::new("daemon-reload", "needed", "done"));
        }
        Ok(changes)
    }

    fn apply_action(&self, action: &str, changes: &[Change]) -> Result<()> {
        if changes.iter().any(|c| c.property == "daemon-reload") {
            systemctl(&["daemon-reload"])?;
            self.refuse(&self.unit()?, Some(action))?;
        }
        self.bring_up(if action == "restart" {
            "try-restart"
        } else {
            "reload"
        })?;
        Ok(())
    }

    fn name(&self) -> String {
        self.name
            .strip_suffix(".service")
            .unwrap_or(&self.name)
            .to_string()
    }

    fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || self.name.starts_with('-')
            || self.name.contains(['*', '?', '[', '/'])
        {
            bail!("invalid service name {:?}", self.name);
        }
        if self.name.ends_with('@') || self.name.contains("@.") {
            bail!("{:?} is a template; name an instance of it", self.name);
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let unit = self.unit()?;
        let wants_up = self.wants_running() || self.enable == Some(true);
        let mut changes = vec![];
        // One that still runs after its file was deleted can be stopped.
        let orphan = !unit.exists && !wants_up && unit.busy();
        // Its file may be deleted further on, or was in an earlier run.
        if !unit.exists && !orphan && !wants_up && self.ensure == Some(Ensure::Stopped) {
            return Ok(changes);
        }
        if !unit.exists && !orphan || (unit.masked && wants_up) {
            // An earlier step (a package install) may provide or unmask the unit.
            let problem = unit.problem();
            if !ctx.may_be_supplied() {
                bail!("service {:?} is {problem}", self.name);
            }
            if let Some(ensure) = self.ensure {
                let new = match ensure {
                    Ensure::Stopped => "stopped",
                    _ => "running",
                };
                changes.push(Change::new("ensure", problem, new));
            }
            if let Some(enable) = self.enable {
                changes.push(Change::new("enable", problem, enable));
            }
            return Ok(changes);
        }
        self.refuse(&unit, None)?;
        let always = self.ensure.and_then(Ensure::action);
        if always == Some("restart") && is_own(self.target()) {
            bail!(
                "Caravel runs as a part of {:?} here, so with restarted it would restart itself in every run",
                self.name
            );
        }
        match self.ensure {
            Some(Ensure::Running) if !unit.active() => {
                changes.push(Change::new("ensure", "stopped", "running"));
            }
            // One that is failing over and over is started anew.
            Some(Ensure::Restarted | Ensure::Reloaded) if !unit.active() && !unit.starting => {
                changes.push(Change::new("ensure", "stopped", "running"));
            }
            // Anything else, such as a crash loop waiting to restart, is still going.
            Some(Ensure::Stopped) if unit.busy() => {
                changes.push(Change::new("ensure", "running", "stopped"));
            }
            _ => {}
        }
        if let Some(enable) = self.enable {
            let state = unit.file_state.as_str();
            let change = if enable {
                state != "enabled"
            } else {
                matches!(state, "enabled" | "enabled-runtime")
            };
            if change {
                changes.push(Change::new("enable", state == "enabled", enable));
            }
        }
        // A service this declaration starts needs no restart, and a stopped one is
        // never started by these.
        let any = |list: &Option<Vec<bool>>| list.iter().flatten().any(|b| *b);
        let action = if any(&self.restart_if) || always == Some("restart") {
            Some("restart")
        } else if any(&self.reload_if) || always == Some("reload") {
            Some("reload")
        } else {
            None
        };
        let starting = changes.iter().any(|c| c.new == json!("running"));
        let due = !starting && self.ensure != Some(Ensure::Stopped);
        if let Some(action) = action.filter(|action| due && unit.takes(action)) {
            self.refuse(&unit, Some(action))?;
            changes.push(change(action));
        }
        let loads_unit = changes.iter().any(|c| {
            c.new == json!("running") || c.new == json!(true) || ACTIONS.contains(&&*c.property)
        });
        if unit.stale && loads_unit {
            changes.insert(0, Change::new("daemon-reload", "needed", "done"));
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<()> {
        self.unit()?;
        let changing = |property| changes.iter().any(|c| c.property == property);
        if changing("daemon-reload") {
            systemctl(&["daemon-reload"])?;
            let action = ACTIONS.iter().copied().find(|a| changing(a));
            self.refuse(&self.unit()?, action)?;
        }
        if changing("enable") {
            if self.enable == Some(true) {
                systemctl(&["enable", "--", self.target()])?;
            } else {
                systemctl(&["disable", "--", self.target()])?;
                if self.unit()?.file_state == "enabled-runtime" {
                    systemctl(&["disable", "--runtime", "--", self.target()])?;
                }
            }
        }
        if changing("ensure") {
            if self.wants_running() {
                self.bring_up("start")?;
            } else {
                systemctl(&["stop", "--", self.target()])?;
            }
        }
        if changing("restart") {
            self.bring_up("try-restart")?;
        } else if changing("reload") {
            self.bring_up("reload")?;
        }
        Ok(())
    }

    fn state(&self) -> Result<Self::Handle> {
        let unit = self.unit()?;
        let mut handle = ServiceHandle {
            name: self.name.clone(),
            ..ServiceHandle::default()
        };
        if unit.exists {
            let ensure = if unit.active() { "running" } else { "stopped" };
            handle.ensure = Some(ensure.into());
            handle.enable = Some(unit.file_state == "enabled");
            handle.masked = Some(unit.masked);
            handle.pid = Some(unit.pid).filter(|pid| *pid > 0);
            handle.description = Some(unit.description);
        }
        Ok(handle)
    }

    fn read(&self, _property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        let unit = self.unit()?;
        Ok(match unit.active() {
            true => moment(self.target(), "ActiveEnterTimestamp")?.into(),
            false => Value::Null,
        })
    }

    fn stays(property: &str, change: &Change) -> bool {
        match &*change.property {
            "restart" => !["pid", "since", "ensure"].contains(&property),
            "enable" | "reload" => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_systemctl_show() {
        let unit = parse_unit(
            "Id=ssh.service\nLoadState=loaded\nActiveState=active\nUnitFileState=enabled\n",
        );
        assert!(unit.exists && unit.active() && !unit.transient);
        assert_eq!(unit.id, "ssh.service");
        assert_eq!(unit.file_state, "enabled");

        let unit = parse_unit("LoadState=not-found\nActiveState=inactive\nUnitFileState=\n");
        assert!(!unit.exists && !unit.active());

        let unit = parse_unit("LoadState=masked\nType=oneshot\nRemainAfterExit=no\n");
        assert!(unit.masked && unit.transient);
    }
}
