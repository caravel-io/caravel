use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::json;

use super::{Context, Resource, State};
use crate::report::Change;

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
}

struct Unit {
    exists: bool,
    active: bool,
    /// systemd's UnitFileState: "enabled", "disabled", "static", ...
    file_state: String,
}

fn systemctl(args: &[&str]) -> Result<String> {
    let out = Command::new("systemctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running systemctl")?;
    if !out.status.success() {
        bail!(
            "systemctl {} failed ({}): {}",
            args.join(" "),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_unit(show: &str) -> Unit {
    let field = |key: &str| {
        show.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .unwrap_or_default()
    };
    Unit {
        exists: field("LoadState") != "not-found",
        active: matches!(field("ActiveState"), "active" | "reloading"),
        file_state: field("UnitFileState").to_string(),
    }
}

impl Service {
    fn unit(&self) -> Result<Unit> {
        let show = systemctl(&[
            "show",
            "--property=LoadState,ActiveState,UnitFileState",
            "--",
            &self.name,
        ])?;
        Ok(parse_unit(&show))
    }
}

impl Resource for Service {
    const TYPE: &'static str = "Service";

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
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let unit = self.unit()?;
        let mut changes = vec![];
        if !unit.exists {
            // In check mode an earlier step (a package install) may provide the unit.
            if !ctx.check {
                bail!("service {:?} does not exist", self.name);
            }
            if let Some(ensure) = self.ensure {
                let new = if ensure == Ensure::Running {
                    "running"
                } else {
                    "stopped"
                };
                changes.push(Change::new("ensure", "not found", new));
            }
            if let Some(enable) = self.enable {
                changes.push(Change::new("enable", "not found", enable));
            }
            return Ok(changes);
        }
        match self.ensure {
            Some(Ensure::Running) if !unit.active => {
                changes.push(Change::new("ensure", "stopped", "running"));
            }
            Some(Ensure::Stopped) if unit.active => {
                changes.push(Change::new("ensure", "running", "stopped"));
            }
            _ => {}
        }
        if let Some(enable) = self.enable {
            let enabled = unit.file_state.starts_with("enabled");
            if enable != enabled {
                if !matches!(
                    unit.file_state.as_str(),
                    "enabled" | "enabled-runtime" | "disabled"
                ) {
                    bail!(
                        "cannot set enable on {:?}: its unit file state is {:?}",
                        self.name,
                        unit.file_state
                    );
                }
                changes.push(Change::new("enable", enabled, enable));
            }
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<State> {
        for change in changes {
            let action = match (change.property, self.ensure, self.enable) {
                ("ensure", Some(Ensure::Running), _) => "start",
                ("ensure", Some(Ensure::Stopped), _) => "stop",
                ("enable", _, Some(true)) => "enable",
                ("enable", _, Some(false)) => "disable",
                _ => continue,
            };
            systemctl(&[action, "--", &self.name])?;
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
                json!(if unit.active { "running" } else { "stopped" }),
            );
            state.insert(
                "enable".into(),
                json!(unit.file_state.starts_with("enabled")),
            );
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_systemctl_show() {
        let unit = parse_unit("LoadState=loaded\nActiveState=active\nUnitFileState=enabled\n");
        assert!(unit.exists && unit.active);
        assert_eq!(unit.file_state, "enabled");

        let unit = parse_unit("LoadState=not-found\nActiveState=inactive\nUnitFileState=\n");
        assert!(!unit.exists && !unit.active);
    }
}
