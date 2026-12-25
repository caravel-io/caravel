use std::cell::OnceCell;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::json;

use super::{Context, Resource, State};
use crate::command;
use crate::report::Change;

const TIMEOUT: Option<Duration> = Some(Duration::from_secs(300));
/// How long a service must stay up after starting.
const SETTLE: Duration = Duration::from_secs(1);

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    Running,
    Stopped,
}

/// A systemd unit. Nothing is enforced unless `ensure` or `enable` is set.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub ensure: Option<Ensure>,
    /// Start at boot.
    pub enable: Option<bool>,
    /// The unit's own name, which differs if `name` is an alias. Resolved once, because
    /// disabling a unit removes its aliases.
    #[serde(skip)]
    id: OnceCell<String>,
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
}

impl Unit {
    fn active(&self) -> bool {
        matches!(self.active_state.as_str(), "active" | "reloading")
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
            "--property=Id,LoadState,ActiveState,UnitFileState,Type,RemainAfterExit,NeedDaemonReload,NRestarts",
            "--",
            self.target(),
        ])?;
        let unit = parse_unit(&show);
        if unit.exists && !unit.id.is_empty() {
            self.id.get_or_init(|| unit.id.clone());
        }
        Ok(unit)
    }

    fn start(&self) -> Result<()> {
        let name = self.target();
        if let Err(e) = systemctl(&["start", "--", name]) {
            bail!("{e}\n{}", journal(name));
        }
        command::pause(SETTLE)?;
        let unit = self.unit()?;
        if !unit.active() || unit.restarts > 0 {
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
    const PROPERTIES: &'static [&'static str] = &["name", "ensure", "enable", "changed"];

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
        let loads_unit = changes
            .iter()
            .any(|c| c.new == json!("running") || c.new == json!(true));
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
                self.start()?;
            } else {
                systemctl(&["stop", "--", self.target()])?;
            }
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
