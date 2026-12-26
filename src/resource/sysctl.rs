//! Kernel settings.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{Ensure, check_permissions, supported};
use super::file::{self, File};
use super::{Context, Resource, State};
use crate::place::Place;
use crate::report::Change;

/// A kernel setting, now and after a restart.
///
/// This sets the value and writes `/etc/sysctl.d/<name>.conf`, which sets it again at boot.
/// `sysctl -a` lists the settings there are. One that belongs to a kernel module only exists
/// while that module is loaded.
///
/// ```lua
/// caravel.core.Sysctl{
///   name = "net.ipv4.ip_forward",
///   value = 1,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Sysctl {
    /// Name of the setting, such as `"vm.swappiness"`. If a part of it has a dot, use slashes
    /// between the parts, as in `"net/ipv4/conf/eth0.100/forwarding"`.
    pub name: String,
    /// Whether Caravel should set it. Defaults to `"present"`. `"absent"` removes the file; the
    /// value stays until the next restart, as the kernel does not say what the default was.
    #[serde(default)]
    pub ensure: Ensure,
    /// The value, such as `10` or `"1024 65000"`. Required unless `ensure = "absent"`.
    #[schemars(extend("x-luau" = "string | number", "x-type" = "string or number"))]
    pub value: Option<Setting>,
    /// Owner of the file. Left alone if not set.
    pub owner: Option<String>,
    /// Group of the file. Left alone if not set.
    pub group: Option<String>,
    /// Octal mode of the file. A new one gets `"0644"`.
    pub mode: Option<String>,
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(untagged)]
pub enum Setting {
    Number(f64),
    Text(String),
}

/// What a `Sysctl` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct SysctlHandle {
    /// The name, with dots between its parts.
    name: String,
    /// The value it has now; `nil` if it cannot be read.
    value: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

const HEADER: &str = "# Managed by Caravel.\n";
const DIRECTORY: &str = "/etc/sysctl.d";

/// The kernel separates several values with tabs, and people with spaces.
fn plain(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Sysctl {
    /// The name with slashes, as below `/proc/sys`. As in `sysctl`, the first separator says
    /// which one is used; the other then stands for itself.
    fn slashed(&self) -> String {
        match self.name.find(['.', '/']) {
            Some(i) if self.name[i..].starts_with('.') => swap(&self.name),
            _ => self.name.clone(),
        }
    }

    fn dotted(&self) -> String {
        swap(&self.slashed())
    }

    fn live_path(&self) -> PathBuf {
        Path::new("/proc/sys").join(self.slashed())
    }

    /// The current value, or `None` if there is no such setting.
    fn live(&self) -> Result<Option<String>> {
        match fs::read_to_string(self.live_path()) {
            Ok(value) => Ok(Some(plain(&value))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading the setting {}", self.dotted())),
        }
    }

    fn wanted(&self) -> Result<String> {
        Ok(match self.value.as_ref().context("value is required")? {
            Setting::Number(number) => number.to_string(),
            Setting::Text(text) => plain(text),
        })
    }

    fn path(&self) -> PathBuf {
        let name = self.dotted().replace('/', "-");
        Path::new(DIRECTORY).join(name + ".conf")
    }

    fn file(&self, ctx: &Context) -> Result<File> {
        if self.ensure == Ensure::Absent {
            return Ok(File::absent(self.path()));
        }
        Ok(File {
            path: self.path(),
            content: Some(format!("{HEADER}{} = {}\n", self.dotted(), self.wanted()?)),
            owner: self.owner.clone(),
            group: self.group.clone(),
            mode: self.mode.clone(),
            sensitive: ctx.secret,
            ..File::default()
        })
    }
}

fn swap(name: &str) -> String {
    let swapped = name.chars().map(|c| match c {
        '.' => '/',
        '/' => '.',
        other => other,
    });
    swapped.collect()
}

impl Resource for Sysctl {
    const TYPE: &'static str = "Sysctl";
    type Handle = SysctlHandle;

    fn name(&self) -> String {
        self.dotted()
    }

    fn validate(&self) -> Result<()> {
        let bad = |c: char| c.is_whitespace() || c.is_control() || "=*?[]#;".contains(c);
        let wrong = |part: &str| part.is_empty() || part == "." || part == "..";
        let name = self.slashed();
        if !name.contains('/') || name.contains(bad) || name.split('/').any(wrong) {
            bail!(
                "name must be that of one setting, such as \"vm.swappiness\", got {:?}",
                self.name
            );
        }
        check_permissions(
            self.ensure,
            self.owner.as_ref(),
            self.group.as_ref(),
            self.mode.as_ref(),
        )?;
        if self.ensure == Ensure::Absent {
            if self.value.is_some() {
                bail!("value is not valid with ensure = \"absent\"");
            }
            return Ok(());
        }
        let value = self.wanted()?;
        if value.is_empty() || value.contains(|c: char| c.is_control()) {
            bail!("value must not be empty or contain control characters");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        let mut changes = Vec::new();
        if self.ensure == Ensure::Present {
            let live = self.live()?;
            if live.is_none() && !ctx.may_be_supplied() {
                bail!(
                    "this kernel has no setting {}; check the name, or load the module it \
                     belongs to first",
                    self.dotted()
                );
            }
            let wanted = self.wanted()?;
            if live.as_ref() != Some(&wanted) {
                let live = live.map_or(Value::Null, Value::String);
                changes.push(Change::new("value", live, wanted));
            }
            if let Some((_, content)) = Place::find(&self.path())?.read()?
                && !content.starts_with(HEADER.as_bytes())
            {
                bail!(
                    "{} exists and is not from Caravel; remove it first",
                    self.path().display()
                );
            }
        }
        let item = self.path().display().to_string();
        if self.ensure == Ensure::Present && !Path::new(DIRECTORY).exists() {
            changes.push(Change::new("ensure", "absent", "present").of(&item));
            return Ok(changes);
        }
        let file = self.file(ctx)?.check(ctx)?;
        changes.extend(file.into_iter().map(|c| c.of(&item)));
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        if self.ensure == Ensure::Present {
            let wanted = self.wanted()?;
            // First, so that a value the kernel refuses is not written to the file.
            if self.live()?.as_ref() != Some(&wanted) {
                fs::write(self.live_path(), &wanted)
                    .with_context(|| format!("the kernel did not accept {wanted:?}"))?;
                let live = self.live()?.unwrap_or_default();
                if live != wanted {
                    bail!(
                        "the kernel turned {wanted:?} into {live:?}; declare that, or it would \
                         change on every run"
                    );
                }
            }
        }
        let ctx = &ctx.quiet();
        // Minimal systems do not have it.
        if self.ensure == Ensure::Present && !Path::new(DIRECTORY).exists() {
            let directory = File {
                path: DIRECTORY.into(),
                ensure: file::Ensure::Directory,
                ..File::default()
            };
            directory.converge(ctx)?;
        }
        self.file(ctx)?.converge(ctx)?;
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let mut state = State::from_iter([("name".to_string(), json!(self.dotted()))]);
        if let Ok(Some(value)) = self.live() {
            state.insert("value".into(), json!(value));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sysctl(parameters: Value) -> Result<Sysctl> {
        let sysctl: Sysctl = serde_json::from_value(parameters)?;
        sysctl.validate()?;
        Ok(sysctl)
    }

    #[test]
    fn names() {
        let both = |name: &str| {
            let s = sysctl(json!({ "name": name, "value": 1 })).unwrap();
            (s.live_path(), s.dotted(), s.path())
        };
        let vlan = both("net/ipv4/conf/eth0.100/forwarding");
        assert_eq!(vlan, both("net.ipv4.conf.eth0/100.forwarding"));
        assert_eq!(
            vlan.0,
            Path::new("/proc/sys/net/ipv4/conf/eth0.100/forwarding")
        );
        assert_eq!(vlan.1, "net.ipv4.conf.eth0/100.forwarding");
        assert_eq!(
            vlan.2,
            Path::new("/etc/sysctl.d/net.ipv4.conf.eth0-100.forwarding.conf")
        );
        for bad in [
            "", "vm", "vm..x", ".vm.x", "/vm/x", "vm/../x", "net.*.x", "vm.a b", "vm.x=1",
        ] {
            assert!(sysctl(json!({ "name": bad, "value": 1 })).is_err(), "{bad}");
        }
    }

    #[test]
    fn values() {
        let value = |value: Value| {
            let s = sysctl(json!({ "name": "vm.x", "value": value }))?;
            s.wanted()
        };
        assert_eq!(value(json!(10)).unwrap(), "10");
        assert_eq!(value(json!(-1)).unwrap(), "-1");
        assert_eq!(value(json!(10.0)).unwrap(), "10");
        assert_eq!(
            value(json!(9_007_199_254_740_991_u64)).unwrap(),
            "9007199254740991"
        );
        assert_eq!(value(json!("1024\t 65000\n")).unwrap(), "1024 65000");
        assert!(value(json!(" ")).is_err());
        assert!(value(Value::Null).is_err());
        assert!(sysctl(json!({ "name": "vm.x", "ensure": "absent", "value": 1 })).is_err());
        assert!(sysctl(json!({ "name": "vm.x", "ensure": "absent" })).is_ok());
    }
}
