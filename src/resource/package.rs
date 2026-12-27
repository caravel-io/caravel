use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Context, Resource, State};
use crate::command::{self, Output};
use crate::report::Change;

/// Long enough for a large install over a slow link.
const TIMEOUT: Option<Duration> = Some(Duration::from_secs(1800));

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
    Latest,
}

/// Packages managed with apt or dnf.
///
/// Names must be real packages; a virtual name is an error that lists the providers.
/// Installing or removing can remove other packages, as the native tool decides. Removing
/// with apt leaves configuration files behind. A held package that would change is an
/// error.
///
/// ```lua
/// caravel.core.Package{
///   names = {"curl", "jq"},
///   refresh = true,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Package {
    /// One package. Set exactly one of `name` and `names`.
    pub name: Option<String>,
    /// Several packages, installed or removed together.
    pub names: Option<Vec<String>>,
    /// Defaults to `"present"`: installed, at any version. `"latest"` also upgrades it
    /// whenever a newer version is available.
    #[serde(default)]
    pub ensure: Ensure,
    /// Exact version, or a prefix such as `"1.26.*"`. Needs a single `name`. May
    /// downgrade.
    pub version: Option<String>,
    /// Refresh the package index first, when something is missing or `ensure` is
    /// `"latest"`. Never in check mode. Not accepted with `"absent"`.
    #[serde(default)]
    pub refresh: bool,
}

/// What a `Package` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct PackageHandle {
    /// The package, when declared with `name`.
    name: Option<String>,
    /// The packages, when declared with `names`.
    names: Option<Vec<String>>,
    /// `"present"` if all are installed, otherwise `"absent"`.
    ensure: String,
    /// Installed version, when declared with `name`.
    version: Option<String>,
    /// Installed versions by package, when declared with `names`.
    versions: Option<BTreeMap<String, String>>,
    /// Whether anything changed, or in check mode would change.
    changed: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Provider {
    Apt,
    Dnf,
}

enum Installed {
    No,
    /// Unpacked or configured only partly.
    Broken,
    Yes(String),
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn prepare(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("LC_ALL", "C");
    command
}

fn run(program: &str, args: &[&str]) -> Result<Output> {
    command::run(&mut prepare(program, args), TIMEOUT)
}

pub(super) fn run_ok(program: &str, args: &[&str]) -> Result<Output> {
    command::run_ok(&mut prepare(program, args), TIMEOUT)
}

pub(super) fn apt_get(args: &[&str]) -> Result<()> {
    let mut all = vec![
        "-y",
        "-q",
        "-o",
        "Dpkg::Options::=--force-confold",
        "-o",
        "DPkg::Lock::Timeout=120",
    ];
    all.extend_from_slice(args);
    run_ok("apt-get", &all)?;
    Ok(())
}

/// Whether `installed` satisfies the pin. The epoch ("2:") may be left out.
fn version_matches(pin: &str, installed: &str) -> bool {
    let matches = |version: &str| match pin.strip_suffix('*') {
        Some(prefix) => version.starts_with(prefix),
        None => version == pin,
    };
    matches(installed) || installed.split_once(':').is_some_and(|(_, v)| matches(v))
}

/// The value of an `apt-cache policy` field in the block for exactly `name`.
fn policy_field(policy: &str, name: &str, field: &str) -> Option<String> {
    let base = name.split(':').next().unwrap_or(name);
    let mut lines = policy.lines();
    lines.find(|l| *l == format!("{name}:") || *l == format!("{base}:"))?;
    lines
        .take_while(|l| l.starts_with(' '))
        .find_map(|l| l.trim().strip_prefix(field).map(|v| v.trim().to_string()))
}

impl Provider {
    pub(super) fn detect() -> Result<Self> {
        if on_path("apt-get") {
            Ok(Self::Apt)
        } else if on_path("dnf") {
            Ok(Self::Dnf)
        } else {
            bail!("no supported package manager found (apt-get or dnf)")
        }
    }

    fn installed(self, name: &str) -> Result<Installed> {
        match self {
            Self::Apt => {
                let out = run(
                    "dpkg-query",
                    &["-W", "-f=${db:Status-Status}|${Version}\n", name],
                )?;
                let mut broken = false;
                for line in out.stdout.lines() {
                    let Some((status, version)) = line.split_once('|') else {
                        continue;
                    };
                    match status {
                        "installed" | "triggers-pending" | "triggers-awaited" => {
                            return Ok(Installed::Yes(version.to_string()));
                        }
                        "not-installed" | "config-files" => {}
                        _ => broken = true,
                    }
                }
                Ok(if broken {
                    Installed::Broken
                } else {
                    Installed::No
                })
            }
            Self::Dnf => {
                let out = run(
                    "rpm",
                    &[
                        "-q",
                        "--qf",
                        "%|EPOCH?{%{EPOCH}:}|%{VERSION}-%{RELEASE}\n",
                        name,
                    ],
                )?;
                Ok(match out.stdout.lines().next() {
                    Some(version) if out.status.success() => Installed::Yes(version.to_string()),
                    _ => Installed::No,
                })
            }
        }
    }

    /// Require a real package of exactly this name. apt would otherwise read some names
    /// as patterns, and both tools install something else for a virtual name. Returns
    /// `false` if nothing is known by the name.
    fn exists(self, name: &str) -> Result<bool> {
        let (found, providers) = match self {
            Self::Apt => {
                let policy = run_ok("apt-cache", &["policy", name])?.stdout;
                let found = policy_field(&policy, name, "Candidate:")
                    .is_some_and(|candidate| candidate != "(none)");
                let mut providers = vec![];
                if !found {
                    let shown = run("apt-cache", &["showpkg", name])?.stdout;
                    // Only trust the answer if it is about this exact name.
                    if shown.lines().next() == Some(&format!("Package: {name}")) {
                        providers = shown
                            .lines()
                            .skip_while(|l| !l.starts_with("Reverse Provides:"))
                            .skip(1)
                            .filter_map(|l| l.split_whitespace().next().map(str::to_string))
                            .collect();
                    }
                }
                (found, providers)
            }
            Self::Dnf => {
                let listed = run("dnf", &["-q", "list", name])?;
                let found = listed.stdout.lines().any(|line| {
                    let first = line.split_whitespace().next().unwrap_or_default();
                    first == name || first.rsplit_once('.').is_some_and(|(n, _)| n == name)
                });
                let mut providers = vec![];
                if !found {
                    let out = run(
                        "dnf",
                        &[
                            "-q",
                            "repoquery",
                            "--qf",
                            "%{name}\n",
                            "--whatprovides",
                            name,
                        ],
                    )?;
                    providers = out.stdout.split_whitespace().map(str::to_string).collect();
                }
                (found, providers)
            }
        };
        let mut providers = providers;
        providers.sort();
        providers.dedup();
        if !providers.is_empty() {
            bail!(
                "{name} is a virtual package provided by {}; declare one of those",
                providers.join(", ")
            );
        }
        Ok(found)
    }

    /// Whether a newer version than the installed one is available.
    fn outdated(self, name: &str) -> Result<bool> {
        match self {
            Self::Apt => {
                let policy = run_ok("apt-cache", &["policy", name])?.stdout;
                let installed = policy_field(&policy, name, "Installed:");
                let candidate = policy_field(&policy, name, "Candidate:");
                Ok(candidate.is_some_and(|c| c != "(none)" && Some(c) != installed))
            }
            Self::Dnf => {
                if dnf_has_update(&[name])? {
                    return Ok(true);
                }
                if dnf_has_update(&["--disableexcludes=all", name])? {
                    bail!("{name} has an update that dnf is configured to exclude");
                }
                Ok(false)
            }
        }
    }

    fn held(self, name: &str) -> Result<bool> {
        Ok(match self {
            Self::Apt => run_ok("apt-mark", &["showhold"])?
                .stdout
                .lines()
                .any(|l| l == name),
            // dnf reports its own locks and excludes.
            Self::Dnf => false,
        })
    }

    fn refresh(self) -> Result<()> {
        match self {
            // Without this option apt-get succeeds when a repository is unreachable.
            Self::Apt => apt_get(&["-o", "APT::Update::Error-Mode=any", "update"]),
            Self::Dnf => {
                run_ok("dnf", &["-q", "-y", "makecache", "--refresh"])?;
                Ok(())
            }
        }
    }
}

fn dnf_has_update(args: &[&str]) -> Result<bool> {
    let mut all = vec!["-q", "check-update"];
    all.extend_from_slice(args);
    let out = run("dnf", &all)?;
    match out.status.code() {
        Some(0) => Ok(false),
        Some(100) => Ok(true),
        _ => bail!("dnf check-update failed: {}", out.explain()),
    }
}

impl Package {
    fn targets(&self) -> Vec<&str> {
        self.name
            .iter()
            .chain(self.names.iter().flatten())
            .map(String::as_str)
            .collect()
    }

    fn plan(&self, provider: Provider, name: &str) -> Result<Option<Change>> {
        let installed = provider.installed(name)?;
        let change = match (self.ensure, installed) {
            (Ensure::Absent, Installed::No) => None,
            (Ensure::Absent, Installed::Broken) => Some(("incomplete".into(), "absent")),
            (Ensure::Absent, Installed::Yes(v)) => Some((v, "absent")),
            (Ensure::Present, Installed::No) => Some(("absent".into(), "present")),
            (Ensure::Latest, Installed::No) => Some(("absent".into(), "latest")),
            (_, Installed::Broken) => Some(("incomplete".into(), "present")),
            (Ensure::Present, Installed::Yes(v)) => match &self.version {
                Some(pin) if !version_matches(pin, &v) => Some((v, pin.as_str())),
                _ => None,
            },
            (Ensure::Latest, Installed::Yes(v)) => {
                provider.outdated(name)?.then_some((v, "latest"))
            }
        };
        Ok(change.map(|(old, new)| Change::new("ensure", old, new).of(name)))
    }

    /// Install, upgrade or remove what `check` found.
    fn change(&self, changes: &[Change]) -> Result<State> {
        let provider = Provider::detect()?;
        let names: Vec<&str> = changes.iter().filter_map(|c| c.item.as_deref()).collect();
        match (provider, self.ensure) {
            (Provider::Apt, Ensure::Absent) => {
                let mut args = vec!["remove"];
                args.extend(&names);
                apt_get(&args)?;
            }
            (Provider::Apt, _) => match &self.version {
                Some(version) => {
                    let pinned = format!("{}={version}", names[0]);
                    apt_get(&["--allow-downgrades", "install", &pinned])?;
                }
                None => {
                    let mut args = vec!["install"];
                    args.extend(&names);
                    apt_get(&args)?;
                }
            },
            (Provider::Dnf, Ensure::Absent) => {
                let mut args = vec!["-y", "-q", "remove"];
                args.extend(&names);
                run_ok("dnf", &args)?;
            }
            (Provider::Dnf, _) => {
                // dnf "install" leaves installed packages alone, so upgrades are separate.
                let mut install = vec![];
                let mut upgrade = vec![];
                for name in &names {
                    match &self.version {
                        Some(version) => {
                            install.push(format!("{name}-{}", version));
                        }
                        None if self.ensure == Ensure::Latest
                            && matches!(provider.installed(name)?, Installed::Yes(_)) =>
                        {
                            upgrade.push(name.to_string());
                        }
                        None => install.push(name.to_string()),
                    }
                }
                for (action, packages) in [("install", install), ("upgrade", upgrade)] {
                    if !packages.is_empty() {
                        let mut args = vec!["-y", "-q", action];
                        args.extend(packages.iter().map(String::as_str));
                        run_ok("dnf", &args)?;
                    }
                }
            }
        }
        // A successful exit is not proof that the request was met.
        for name in names {
            let ok = match (self.ensure, provider.installed(name)?) {
                (Ensure::Absent, state) => matches!(state, Installed::No),
                (_, Installed::Yes(v)) => {
                    self.version.as_ref().is_none_or(|p| version_matches(p, &v))
                }
                _ => false,
            };
            if !ok {
                bail!("the package manager succeeded but {name} is not as declared");
            }
        }
        Ok(State::new())
    }
}

impl Resource for Package {
    const TYPE: &'static str = "Package";
    type Handle = PackageHandle;
    fn name(&self) -> String {
        self.targets().join(", ")
    }

    fn keys(&self) -> Vec<String> {
        self.targets().iter().map(|n| n.to_string()).collect()
    }

    fn validate(&self) -> Result<()> {
        if self.name.is_some() == self.names.is_some() {
            bail!("set exactly one of name and names");
        }
        if self.targets().is_empty() {
            bail!("names must not be empty");
        }
        for name in self.targets() {
            // Names are passed to apt-get and dnf, where a leading "-" is an option and
            // a trailing "-" means "remove".
            let ok = name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !name.ends_with('-')
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-._:~".contains(c));
            if !ok {
                bail!("invalid package name {name:?}");
            }
        }
        if let Some(version) = &self.version {
            if self.names.is_some() || self.ensure != Ensure::Present {
                bail!("version needs a single name and ensure = \"present\"");
            }
            let exact = version.strip_suffix('*').unwrap_or(version);
            let ok = exact.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !exact.ends_with('-')
                && exact
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-._:~^".contains(c));
            if !ok {
                bail!("invalid version {version:?}");
            }
        }
        if self.refresh && self.ensure == Ensure::Absent {
            bail!("refresh has no effect with ensure = \"absent\"");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let provider = Provider::detect()?;
        if self.refresh && !ctx.check {
            // Only when the index matters: something is missing or must be current.
            let mut needed = self.ensure == Ensure::Latest;
            for name in self.targets() {
                needed |= !matches!(
                    provider.installed(name)?,
                    Installed::Yes(v) if self.version.as_ref().is_none_or(|p| version_matches(p, &v))
                );
            }
            if needed {
                provider.refresh()?;
            }
        }

        let mut changes = vec![];
        for name in self.targets() {
            let Some(change) = self.plan(provider, name)? else {
                continue;
            };
            if provider.held(name)? {
                bail!("{name} is held; release it with apt-mark unhold");
            }
            if self.ensure != Ensure::Absent
                && matches!(provider.installed(name)?, Installed::No)
                && !provider.exists(name)?
                && !(ctx.check && (ctx.pending || self.refresh))
            {
                bail!("no package named {name}; if the index is out of date, set refresh = true");
            }
            changes.push(change);
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<State> {
        // Stopped halfway, dpkg and rpm can leave a broken package database.
        command::to_the_end(|| self.change(changes))
    }

    fn state(&self) -> Result<State> {
        let provider = Provider::detect()?;
        let mut versions = Map::new();
        for name in self.targets() {
            if let Installed::Yes(version) = provider.installed(name)? {
                versions.insert(name.to_string(), Value::String(version));
            }
        }
        let all = versions.len() == self.targets().len();
        let mut state = State::new();
        state.insert(
            "ensure".into(),
            json!(if all { "present" } else { "absent" }),
        );
        if let Some(name) = &self.name {
            state.insert("name".into(), json!(name));
            if let Some(version) = versions.get(name) {
                state.insert("version".into(), version.clone());
            }
        } else {
            state.insert("names".into(), json!(self.names));
            state.insert("versions".into(), Value::Object(versions));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_pins() {
        assert!(version_matches("1.26.3-1", "1.26.3-1"));
        assert!(version_matches("1.26.*", "1.26.3-1"));
        assert!(version_matches("1.26.*", "2:1.26.3-1"));
        assert!(version_matches("2:1.26.3-1", "2:1.26.3-1"));
        assert!(!version_matches("1.26", "1.26.3-1"));
    }

    #[test]
    fn reads_only_the_exact_policy_block() {
        let policy = "xyz-one:\n  Installed: (none)\n  Candidate: 1.0\nfoo:\n  Candidate: 2.0\n";
        assert_eq!(policy_field(policy, "xyz.", "Candidate:"), None);
        assert_eq!(
            policy_field(policy, "foo", "Candidate:").as_deref(),
            Some("2.0")
        );
        assert_eq!(
            policy_field(policy, "foo:arm64", "Candidate:").as_deref(),
            Some("2.0")
        );
    }
}
