//! Kernel settings.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    Ensure, MANAGED, Owner, SENSITIVE, check_permissions, refuse_foreign, supported,
};
use super::file::{self, File};
use super::{Context, Resource};
use crate::report::Change;

/// A kernel setting, now and after a restart.
///
/// This sets the value and writes `/etc/sysctl.d/zzz-caravel-1-<name>.conf`, which sets it again at
/// boot. `sysctl -a` lists the settings there are. One that belongs to a kernel module only exists
/// while that module is loaded. To have it set at boot as well, load the module with a file in
/// `/etc/modules-load.d`.
///
/// The files are read by alphabet, and the last one counts. The name puts those of Caravel after
/// nearly all others. If a file that comes even later, such as `zzzz.conf`, has another value for the setting,
/// that one counts after a restart, until the next run, and Caravel warns about it. `sysctl --system` reads `/etc/sysctl.conf`
/// last, so remove the setting there. The older `sysctl` of RHEL 8 and Ubuntu 22.04 also skips an empty
/// `value`, which a restart does apply.
///
/// Some settings change others. `net.ipv4.ip_forward` and those that end in `.all.forwarding` set
/// the forwarding of every interface, so declare them before the setting of a single interface. At
/// boot they also come first, as `zzz-caravel-0-<name>.conf`. For all others, the order at boot is
/// that of the alphabet, not of the manifest.
///
/// ```lua
/// caravel.core.Sysctl{
///   name  = "net.ipv4.ip_forward",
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
    /// value stays until the next restart, as the kernel does not say what the default was. After
    /// that it is the default, or what another file sets.
    #[serde(default)]
    pub ensure: Ensure,
    /// The value, such as `10` or `"1024 65000"`, written as the kernel shows it: `16`, not
    /// `"0x10"`. A number of 2^53 or more needs quotes, as Lua would round it. Required unless
    /// `ensure = "absent"`.
    #[schemars(extend("x-luau" = "string | number", "x-type" = "string or number"))]
    pub value: Option<Setting>,
    /// Owner of the file. Left alone if not set.
    pub owner: Option<Owner>,
    /// Group of the file. Left alone if not set.
    pub group: Option<Owner>,
    /// Octal mode of the file. A new one gets `"0644"`.
    pub mode: Option<String>,
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(untagged, expecting = "it must be a string or a number")]
pub enum Setting {
    Number(f64),
    Text(String),
}

/// What a `Sysctl` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct SysctlHandle {
    /// The name, with dots between its parts.
    name: String,
    /// The value it has now; `nil` if it cannot be read.
    value: Option<String>,
    /// The file that sets it when the system starts.
    path: String,
}

const DIRECTORY: &str = "/etc/sysctl.d";
/// What systemd reads at boot. Of files with the same name, only the one in the first of these counts.
const DIRECTORIES: [&str; 4] = [
    DIRECTORY,
    "/run/sysctl.d",
    "/usr/local/lib/sysctl.d",
    "/usr/lib/sysctl.d",
];
/// These set the forwarding of every interface, and reset other settings of them.
const BROAD: [&str; 3] = [
    "net.ipv4.ip_forward",
    "net.ipv4.conf.all.forwarding",
    "net.ipv6.conf.all.forwarding",
];
/// From here on, Lua cannot hold every whole number.
const TOO_LARGE: f64 = 9_007_199_254_740_992.0;

/// The kernel separates several values with tabs, and people with spaces.
fn plain(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A name with slashes, as below `/proc/sys`. As in `sysctl`, the first separator says which one is used; the
/// other then stands for itself.
fn slashed(name: &str) -> String {
    match name.find(['.', '/']) {
        Some(i) if name[i..].starts_with('.') => swap(name),
        _ => name.to_string(),
    }
}

/// The value that the text of a file has for the setting `wanted`, whose name has slashes.
fn value_in(text: &str, wanted: &str) -> Option<String> {
    let lines = text.lines().map(str::trim);
    let settings = lines.filter(|line| !line.starts_with(['#', ';']));
    let mut pairs = settings.filter_map(|line| line.split_once('='));
    // With a minus, a failure is ignored.
    let name = |name: &str| slashed(name.trim_start_matches('-').trim());
    pairs
        .rfind(|(given, _)| name(given) == wanted)
        .map(|(_, value)| plain(value))
}

/// The file that wins over `own` at boot with another value, if there is one, as it comes later.
fn winner(own: &Path, name: &str, value: &str) -> Option<(PathBuf, String)> {
    let mut later = BTreeMap::new();
    for directory in DIRECTORIES {
        for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
            let file = entry.file_name();
            let is_conf = Path::new(&file).extension().is_some_and(|e| e == "conf");
            if is_conf && Some(file.as_os_str()) > own.file_name() {
                later.entry(file).or_insert(entry.path());
            }
        }
    }
    let found = later.into_values().rev().find_map(|path| {
        let text = fs::read(&path).ok()?;
        let value = value_in(&String::from_utf8_lossy(&text), name)?;
        Some((path, value))
    });
    found.filter(|(_, other)| other != value)
}

impl Sysctl {
    fn slashed(&self) -> String {
        slashed(&self.name)
    }

    fn dotted(&self) -> String {
        swap(&self.slashed())
    }

    fn live_path(&self) -> PathBuf {
        Path::new("/proc/sys").join(self.slashed())
    }

    /// The current value, or `None` if there is no such setting.
    fn live(&self) -> Result<Option<String>> {
        let path = self.live_path();
        match fs::read(&path) {
            Ok(value) => Ok(Some(plain(&String::from_utf8_lossy(&value)))),
            Err(e) => match e.kind() {
                // The last two: a part of the name is a setting, or it is the name of a group.
                ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::IsADirectory => {
                    Ok(None)
                }
                // Some cannot be read until they have been set once.
                _ if e.raw_os_error() == Some(nix::libc::EIO) => Ok(Some(String::new())),
                _ if fs::metadata(&path).is_ok_and(|m| m.mode() & 0o444 == 0) => bail!(
                    "{} can only be written, so there is no way to tell whether it is set; use an \
                     Exec",
                    self.dotted()
                ),
                _ => Err(e).with_context(|| format!("reading the setting {}", self.dotted())),
            },
        }
    }

    /// Whether the value must not be shown: a decrypted secret, or one that only root can read, as it
    /// may be a secret from an earlier run.
    fn is_private(&self, ctx: &Context) -> bool {
        ctx.secret || fs::metadata(self.live_path()).is_ok_and(|m| m.mode() & 0o004 == 0)
    }

    /// Give the kernel the value, which it has to keep as it is.
    fn set(&self, wanted: &str) -> Result<()> {
        // With a line ending, as writing nothing at all would not empty it.
        if let Err(e) = fs::write(self.live_path(), format!("{wanted}\n")) {
            let what = match e.kind() {
                ErrorKind::InvalidInput => format!("the kernel did not accept {wanted:?}"),
                _ => format!("changing the setting {}", self.dotted()),
            };
            return Err(e).context(what);
        }
        let live = self.live()?.unwrap_or_default();
        if live != wanted {
            bail!(
                "the kernel turned {wanted:?} into {live:?}, so it was put back as it was; \
                 declare a value as the kernel shows it, or it would change on every run"
            );
        }
        Ok(())
    }

    fn wanted(&self) -> Result<String> {
        Ok(match self.value.as_ref().context("value is required")? {
            Setting::Number(number) if number.fract() != 0.0 || number.abs() >= TOO_LARGE => {
                bail!("value is not a whole number below 2^53; put it in quotes")
            }
            // Adding 0 makes 0 of -0.
            Setting::Number(number) => (number + 0.0).to_string(),
            Setting::Text(text) => plain(text),
        })
    }

    fn path(&self) -> PathBuf {
        let name = self.dotted();
        let order = u8::from(!BROAD.contains(&name.as_str()));
        // No interface can have a colon in its name.
        let name = name.replace('/', ":");
        Path::new(DIRECTORY).join(format!("zzz-caravel-{order}-{name}.conf"))
    }

    /// Write the file that sets it at boot.
    fn write(&self, ctx: &Context) -> Result<()> {
        // Minimal systems do not have it.
        if !Path::new(DIRECTORY).exists() {
            let directory = File {
                path: DIRECTORY.into(),
                ensure: file::Ensure::Directory,
                ..File::default()
            };
            directory.converge(ctx)?;
        }
        self.file(ctx)?.converge(ctx)
    }

    fn file(&self, ctx: &Context) -> Result<File> {
        if self.ensure == Ensure::Absent {
            return Ok(File::absent(self.path()));
        }
        Ok(File {
            path: self.path(),
            content: Some(format!("{MANAGED}{} = {}\n", self.dotted(), self.wanted()?)),
            owner: self.owner.clone(),
            group: self.group.clone(),
            mode: self.mode.clone(),
            sensitive: ctx.secret.into(),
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
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = SysctlHandle;

    fn name(&self) -> String {
        self.dotted()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => vec![self.path()],
        }
    }

    fn validate(&self) -> Result<()> {
        let bad = |c: char| c.is_whitespace() || c.is_control() || "=*?[]#;".contains(c);
        let wrong = |part: &str| part.is_empty() || part == "." || part == "..";
        let name = self.slashed();
        if self.name.starts_with("/proc/sys/") {
            bail!("name must be without /proc/sys/, got {:?}", self.name);
        }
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
        if value.contains(|c: char| c.is_control()) {
            bail!("value must not contain control characters");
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
                let live = match self.is_private(ctx) {
                    true => json!(SENSITIVE),
                    false => json!(live),
                };
                changes.push(Change::new("value", live, wanted));
            }
        }
        refuse_foreign(&self.path(), "remove it first")?;
        if self.ensure == Ensure::Present && !Path::new(DIRECTORY).exists() {
            changes.push(
                Change::new("ensure", "absent", "present").of(&self.path().display().to_string()),
            );
            return Ok(changes);
        }
        changes.extend(self.file(ctx)?.check_as_item(ctx)?);
        if self.ensure == Ensure::Present
            && let Some((path, other)) = winner(&self.path(), &self.slashed(), &self.wanted()?)
        {
            let other = match self.is_private(ctx) {
                true => "another value".to_string(),
                false => format!("{other:?}"),
            };
            ctx.warn(format!(
                "{} sets {} to {other} at the next restart, as it is read after the file of Caravel; remove the \
                 setting there",
                path.display(),
                self.dotted()
            ));
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let ctx = &ctx.quiet();
        if self.ensure == Ensure::Absent {
            self.file(ctx)?.converge(ctx)?;
            return Ok(());
        }
        let wanted = self.wanted()?;
        let before = self.live()?.filter(|live| *live != wanted);
        // First, so that a value the kernel refuses is not written to the file.
        let set = match &before {
            Some(_) => self.set(&wanted),
            None => Ok(()),
        };
        let done = set.and_then(|()| self.write(ctx));
        if let (Err(_), Some(before)) = (&done, before) {
            // Or it would stay, while the run says that nothing changed.
            let _ = fs::write(self.live_path(), format!("{before}\n"));
        }
        done
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        Ok(self.live()?.is_some())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(SysctlHandle {
            name: self.dotted(),
            value: self.live().ok().flatten(),
            path: self.path().display().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::example;
    use serde_json::Value;

    use super::*;

    fn sysctl(parameters: Value) -> Result<Sysctl> {
        example(parameters, json!({}))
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
            Path::new("/etc/sysctl.d/zzz-caravel-1-net.ipv4.conf.eth0:100.forwarding.conf")
        );
        let forward = both("net.ipv4.ip_forward").2;
        assert!(forward.ends_with("zzz-caravel-0-net.ipv4.ip_forward.conf"));
        for bad in [
            "/proc/sys/vm/x",
            "",
            "vm",
            "vm..x",
            ".vm.x",
            "/vm/x",
            "vm/../x",
            "net.*.x",
            "vm.a b",
            "vm.x=1",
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
        assert_eq!(value(json!(-0.0)).unwrap(), "0");
        assert_eq!(value(json!("")).unwrap(), "");
        assert!(value(json!(1.5)).is_err());
        assert!(value(json!(9_007_199_254_740_992_u64)).is_err());
        assert!(value(json!("a\0b")).is_err());
        assert!(value(Value::Null).is_err());
        assert!(sysctl(json!({ "name": "vm.x", "ensure": "absent", "value": 1 })).is_err());
        assert!(sysctl(json!({ "name": "vm.x", "ensure": "absent" })).is_ok());
    }
}
