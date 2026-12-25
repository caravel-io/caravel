use std::process::{Command, Output, Stdio};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::json;

use super::{Context, Resource, State};
use crate::report::Change;

#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
    Latest,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub name: String,
    #[serde(default)]
    pub ensure: Ensure,
}

#[derive(Clone, Copy)]
enum Provider {
    Apt,
    Dnf,
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn run(program: &str, args: &[&str]) -> Result<Output> {
    Command::new(program)
        .args(args)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running {program}"))
}

fn run_ok(program: &str, args: &[&str]) -> Result<Output> {
    let output = run(program, args)?;
    if !output.status.success() {
        bail!(
            "{program} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output)
}

impl Provider {
    fn detect() -> Result<Self> {
        if on_path("apt-get") {
            Ok(Self::Apt)
        } else if on_path("dnf") {
            Ok(Self::Dnf)
        } else {
            bail!("no supported package manager found (apt-get or dnf)")
        }
    }

    fn installed_version(self, name: &str) -> Result<Option<String>> {
        match self {
            Self::Apt => {
                let out = run(
                    "dpkg-query",
                    &["-W", "-f=${db:Status-Abbrev}|${Version}\n", name],
                )?;
                Ok(String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .find_map(|line| {
                        let (status, version) = line.split_once('|')?;
                        // "ii" installed; "hi" installed and held.
                        matches!(status.trim(), "ii" | "hi").then(|| version.to_string())
                    }))
            }
            Self::Dnf => {
                let out = run("rpm", &["-q", "--qf", "%{VERSION}-%{RELEASE}\n", name])?;
                Ok(out.status.success().then(|| {
                    String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string()
                }))
            }
        }
    }

    /// Whether a newer version than the installed one is available.
    fn outdated(self, name: &str) -> Result<bool> {
        match self {
            Self::Apt => {
                let out = run_ok("apt-cache", &["policy", name])?;
                let text = String::from_utf8_lossy(&out.stdout);
                let field = |key: &str| {
                    text.lines()
                        .find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim().to_string()))
                };
                let installed = field("Installed:");
                let candidate = field("Candidate:");
                Ok(candidate.is_some_and(|c| c != "(none)" && Some(c) != installed))
            }
            Self::Dnf => {
                let out = run("dnf", &["-q", "check-update", name])?;
                match out.status.code() {
                    Some(0) => Ok(false),
                    Some(100) => Ok(true),
                    _ => bail!(
                        "dnf check-update {name} failed: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ),
                }
            }
        }
    }

    fn set(self, name: &str, ensure: Ensure, installed: bool) -> Result<()> {
        match self {
            Self::Apt => {
                let action = if ensure == Ensure::Absent {
                    "remove"
                } else {
                    "install"
                };
                run_ok(
                    "apt-get",
                    &[
                        action,
                        "-y",
                        "-q",
                        "-o",
                        "Dpkg::Options::=--force-confold",
                        name,
                    ],
                )?;
            }
            Self::Dnf => {
                let action = match (ensure, installed) {
                    (Ensure::Absent, _) => "remove",
                    (Ensure::Latest, true) => "upgrade",
                    _ => "install",
                };
                run_ok("dnf", &[action, "-y", "-q", name])?;
            }
        }
        Ok(())
    }
}

impl Resource for Package {
    const TYPE: &'static str = "Package";

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        // The name is passed to apt-get and dnf, where a leading "-" is an option and
        // a trailing "-" means "remove".
        let ok = self.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && !self.name.ends_with('-')
            && self
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-._:~".contains(c));
        if !ok {
            bail!("invalid package name {:?}", self.name);
        }
        Ok(())
    }

    fn check(&self, _ctx: &Context) -> Result<Vec<Change>> {
        let provider = Provider::detect()?;
        let installed = provider.installed_version(&self.name)?;
        let change = match (self.ensure, installed) {
            (Ensure::Present, None) => Some(Change::new("ensure", "absent", "present")),
            (Ensure::Latest, None) => Some(Change::new("ensure", "absent", "latest")),
            (Ensure::Absent, Some(v)) => Some(Change::new("ensure", v, "absent")),
            (Ensure::Latest, Some(v)) if provider.outdated(&self.name)? => {
                Some(Change::new("ensure", v, "latest"))
            }
            _ => None,
        };
        Ok(change.into_iter().collect())
    }

    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<State> {
        let provider = Provider::detect()?;
        let installed = provider.installed_version(&self.name)?.is_some();
        provider.set(&self.name, self.ensure, installed)?;
        // A successful exit is not proof: virtual packages install something else.
        let now = provider.installed_version(&self.name)?.is_some();
        if now == (self.ensure == Ensure::Absent) {
            bail!(
                "package manager succeeded but {} is {}; is it a virtual package or group?",
                self.name,
                if now {
                    "still installed"
                } else {
                    "not installed"
                }
            );
        }
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let version = Provider::detect()?.installed_version(&self.name)?;
        let mut state = State::new();
        state.insert("name".into(), json!(self.name));
        state.insert(
            "ensure".into(),
            json!(if version.is_some() {
                "present"
            } else {
                "absent"
            }),
        );
        if let Some(version) = version {
            state.insert("version".into(), json!(version));
        }
        Ok(state)
    }
}
