use std::cell::OnceCell;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{Action, Context, Resource, State};
use crate::command;
use crate::report::Change;

const TIMEOUT: Option<Duration> = Some(Duration::from_secs(300));
/// How long a service must stay up after starting.
const SETTLE: Duration = Duration::from_secs(1);

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    Running,
    Stopped,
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
/// later. An edited unit file is reloaded (`daemon-reload`) first. Neither restart nor
/// reload ever starts a stopped service.
///
/// ```lua
/// local web = caravel.core.Service{
///   name = "nginx",
///   ensure = "running",
///   enable = true,
/// }
///
/// caravel.core.File{
///   path = "/etc/nginx/conf.d/status.conf",
///   content = "server { listen 8080; }\n",
///   on_change = web.reload,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Service {
    /// The unit, such as `"nginx"`. For a template unit name an instance, such as
    /// `"getty@tty2"`.
    pub name: String,
    /// `"running"` or `"stopped"`. Left alone if omitted.
    pub ensure: Option<Ensure>,
    /// Start at boot. Left alone if omitted.
    pub enable: Option<bool>,
    /// Reload if any is true, unless this declaration is what starts the service.
    pub reload_if: Option<Vec<bool>>,
    /// Restart if any is true. Wins over `reload_if`.
    pub restart_if: Option<Vec<bool>>,
    /// The unit's own name, which differs if `name` is an alias. Resolved once, because
    /// disabling a unit removes its aliases.
    #[serde(skip)]
    id: OnceCell<String>,
}

/// What a `Service` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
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
    /// Whether it changed, or in check mode would change.
    changed: bool,
    /// Restart now; as an `on_change` value, at the end of the run.
    restart: Action,
    /// Reload now; as an `on_change` value, at the end of the run.
    reload: Action,
}

struct Unit {
    id: String,
    exists: bool,
    masked: bool,
    /// systemd's ActiveState: "active", "inactive", "activating", "failed", ...
    active_state: String,
    /// systemd's UnitFileState: "enabled", "disabled", "static", ...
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
}

fn systemctl(args: &[&str]) -> Result<String> {
    let out = command::run(Command::new("systemctl").args(args), TIMEOUT)?;
    if !out.status.success() {
        bail!(
            "systemctl {} failed ({}): {}",
            args.join(" "),
            out.status,
            out.explain()
        );
    }
    Ok(out.stdout)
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
        masked: field("LoadState") == "masked" || field("UnitFileState").starts_with("masked"),
        active_state: field("ActiveState").to_string(),
        file_state: field("UnitFileState").to_string(),
        transient: field("Type") == "oneshot" && field("RemainAfterExit") != "yes",
        stale: field("NeedDaemonReload") == "yes",
        restarts: field("NRestarts").parse().unwrap_or(0),
        can_reload: field("CanReload") == "yes",
        pid: field("MainPID").parse().unwrap_or(0),
        description: field("Description").to_string(),
    }
}

/// The last log lines of a unit, to explain why it did not start.
fn journal(name: &str) -> String {
    let unit = format!("--unit={name}");
    command::run(
        Command::new("journalctl").args([&unit, "--lines=10", "--no-pager", "--quiet"]),
        TIMEOUT,
    )
    .map(|out| out.explain())
    .unwrap_or_default()
}

impl Service {
    fn target(&self) -> &str {
        self.id.get().unwrap_or(&self.name)
    }

    fn unit(&self) -> Result<Unit> {
        let show = systemctl(&[
            "show",
            "--property=Id,LoadState,ActiveState,UnitFileState,Type,RemainAfterExit,NeedDaemonReload,NRestarts,CanReload,MainPID,Description",
            "--",
            self.target(),
        ])?;
        let unit = parse_unit(&show);
        if unit.exists && !unit.id.is_empty() {
            self.id.get_or_init(|| unit.id.clone());
        }
        Ok(unit)
    }

    /// Run `start`, `try-restart` or `reload`, then make sure the unit stays up.
    fn bring_up(&self, verb: &str) -> Result<()> {
        // A manual start resets systemd's restart count; a reload does not.
        let before = if verb == "start" {
            0
        } else {
            self.unit()?.restarts
        };
        let name = self.target();
        if let Err(e) = systemctl(&[verb, "--", name]) {
            bail!("{e}\n{}", journal(name));
        }
        command::pause(SETTLE)?;
        let unit = self.unit()?;
        if !unit.active() || unit.restarts > before {
            bail!(
                "{name} did not stay running (state {})\n{}",
                unit.active_state,
                journal(name)
            );
        }
        Ok(())
    }
}

impl Resource for Service {
    const TYPE: &'static str = "Service";
    type Handle = ServiceHandle;
    const ACTIONS: &'static [&'static str] = &["restart", "reload"];

    fn check_params(params: &mlua::Table) -> Result<()> {
        for field in ["reload_if", "restart_if"] {
            let Ok(list) = params.raw_get::<mlua::Table>(field) else {
                continue;
            };
            if list
                .raw_get::<mlua::Value>("changed")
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

    fn check_action(&self, ctx: &Context, action: &'static str) -> Result<Vec<Change>> {
        let unit = self.unit()?;
        if !unit.exists || unit.masked {
            if !ctx.may_be_supplied() {
                let problem = if unit.exists { "masked" } else { "not found" };
                bail!("service {:?} is {problem}", self.name);
            }
            return Ok(vec![Change::new(action, "running", done(action))]);
        }
        // In check mode a start that has not happened yet still counts as running.
        let starting = ctx.check && self.ensure == Some(Ensure::Running);
        let running = if action == "restart" {
            unit.busy()
        } else {
            unit.active()
        };
        if !(running || starting) {
            return Ok(vec![]);
        }
        if action == "reload" && !unit.can_reload {
            bail!("{:?} cannot be reloaded; use restart", self.name);
        }
        let mut changes = vec![Change::new(action, "running", done(action))];
        if unit.stale {
            changes.insert(0, Change::new("daemon-reload", "needed", "done"));
        }
        Ok(changes)
    }

    fn apply_action(&self, action: &'static str, changes: &[Change]) -> Result<State> {
        if changes.iter().any(|c| c.property == "daemon-reload") {
            systemctl(&["daemon-reload"])?;
        }
        self.bring_up(if action == "restart" {
            "try-restart"
        } else {
            "reload"
        })?;
        Ok(State::new())
    }

    fn name(&self) -> String {
        self.name
            .strip_suffix(".service")
            .unwrap_or(&self.name)
            .to_string()
    }

    fn validate(&self) -> Result<()> {
        if self.name.is_empty() || self.name.starts_with('-') || self.name.contains(['*', '?', '/'])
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
        let wants_up = self.ensure == Some(Ensure::Running) || self.enable == Some(true);
        let mut changes = vec![];
        if !unit.exists || (unit.masked && wants_up) {
            // An earlier step (a package install) may provide or unmask the unit.
            let problem = if unit.exists { "masked" } else { "not found" };
            if !ctx.may_be_supplied() {
                bail!("service {:?} is {problem}", self.name);
            }
            if let Some(ensure) = self.ensure {
                let new = if ensure == Ensure::Running {
                    "running"
                } else {
                    "stopped"
                };
                changes.push(Change::new("ensure", problem, new));
            }
            if let Some(enable) = self.enable {
                changes.push(Change::new("enable", problem, enable));
            }
            return Ok(changes);
        }
        match self.ensure {
            Some(Ensure::Running) if unit.transient => bail!(
                "{:?} is a oneshot without RemainAfterExit, so it cannot be kept running",
                self.name
            ),
            Some(Ensure::Running) if !unit.active() => {
                changes.push(Change::new("ensure", "stopped", "running"));
            }
            // Anything else, such as a crash loop waiting to restart, is still going.
            Some(Ensure::Stopped)
                if !matches!(unit.active_state.as_str(), "inactive" | "failed") =>
            {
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
                if !matches!(state, "enabled" | "enabled-runtime" | "disabled") {
                    bail!(
                        "cannot set enable on {:?}: its unit file state is {state:?}",
                        self.name
                    );
                }
                changes.push(Change::new("enable", state == "enabled", enable));
            }
        }
        // A service this declaration starts needs no restart, and a stopped one is
        // never started by these.
        let any = |list: &Option<Vec<bool>>| list.iter().flatten().any(|b| *b);
        let action = if any(&self.restart_if) {
            Some("restart")
        } else if any(&self.reload_if) {
            Some("reload")
        } else {
            None
        };
        let starting = changes.iter().any(|c| c.new == json!("running"));
        if let Some(action) = action.filter(|_| !starting && self.ensure != Some(Ensure::Stopped)) {
            let running = if action == "restart" {
                unit.busy()
            } else {
                unit.active()
            };
            if running {
                if action == "reload" && !unit.can_reload {
                    bail!("{:?} cannot be reloaded; use restart_if", self.name);
                }
                changes.push(Change::new(action, "running", done(action)));
            }
        }
        let loads_unit = changes.iter().any(|c| {
            c.new == json!("running") || c.new == json!(true) || Self::ACTIONS.contains(&c.property)
        });
        if unit.stale && loads_unit {
            changes.insert(0, Change::new("daemon-reload", "needed", "done"));
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<State> {
        self.unit()?;
        let changing = |property| changes.iter().any(|c| c.property == property);
        if changing("daemon-reload") {
            systemctl(&["daemon-reload"])?;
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
            if self.ensure == Some(Ensure::Running) {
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
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let unit = self.unit()?;
        let mut state = State::new();
        state.insert("name".into(), json!(self.name));
        if unit.exists {
            state.insert(
                "ensure".into(),
                json!(if unit.active() { "running" } else { "stopped" }),
            );
            state.insert("enable".into(), json!(unit.file_state == "enabled"));
            state.insert("masked".into(), json!(unit.masked));
            if unit.pid > 0 {
                state.insert("pid".into(), json!(unit.pid));
            }
            state.insert("description".into(), json!(unit.description));
        }
        Ok(state)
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
