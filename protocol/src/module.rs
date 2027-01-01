//! Modules that a `caravel-server` keeps, and the names in every module.
//!
//! A version is a package with the code, and a binary for each system if there is code in Rust. `Caravel.lock` has
//! the SHA-256 of each, which is what decides: the server only stores them. `docs/dev/SERVER_SECURITY.md` has the rules.

use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::package::MOST_PACKED;

/// The settings of a project or a module.
pub const CONFIG_FILE: &str = "Caravel.toml";
/// A module with this file has code in Rust.
pub const CARGO: &str = "Cargo.toml";
/// Where the binaries of a module are, and what they say about their resources.
pub const FOLDER: &str = "artifacts";
pub const DESCRIPTION: &str = "description.json";
/// The name that only the modules that come with Caravel can have.
pub const EXTRAS: &str = "extras";

/// The three numbers of a release, such as `v1.2.0`. Others, such as `v1` or `v1.0.0-rc1`, are
/// never offered or fetched unless somebody names them.
pub fn release_numbers(tag: &str) -> Option<[u64; 3]> {
    let parts: Vec<&str> = tag.strip_prefix('v').unwrap_or(tag).split('.').collect();
    let number = |part: &str| {
        let plain = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        part.parse().ok().filter(|_| plain)
    };
    match parts[..] {
        [a, b, c] => Some([number(a)?, number(b)?, number(c)?]),
        _ => None,
    }
}

/// Names that a module cannot have, as they are something else under `caravel`.
const TAKEN: [&str; 6] = ["core", "secret", "encrypt", "unlock", "try", "failure"];
/// The same for functions with data.
pub const FUNCTIONS: [&str; 7] = ["json", "yaml", "toml", "base64", "sha256", "read", "merge"];

pub fn check_module_name(name: &str) -> Result<()> {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !plain {
        bail!(
            "a module's name must be small letters, digits and _, such as \"apache\", not {name:?}"
        );
    }
    if TAKEN.contains(&name) || FUNCTIONS.contains(&name) {
        bail!("a module cannot be called {name:?}, as caravel.{name} is part of Caravel");
    }
    Ok(())
}

/// The most systems that a version can have binaries for.
const MOST_SYSTEMS: usize = 8;
const LONGEST_NAME: usize = 64;
const LONGEST_TAG: usize = 100;

/// One file of a version, which is stored under its hash.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub sha256: String,
    pub size: u64,
}

/// A version of a module on a server.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct HostedModule {
    pub name: String,
    pub tag: String,
    /// Its package: see [`package`].
    pub code: Stored,
    /// By system, such as `linux-x86_64`.
    pub artifacts: BTreeMap<String, Stored>,
}

/// Asks for a version.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct WantedModule {
    pub name: String,
    pub tag: String,
}

/// Asks which versions of a module there are.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct WantedVersions {
    pub name: String,
}

/// Their tags, the last one that was published first. No more than [`MOST_VERSIONS`].
#[derive(Serialize, Deserialize)]
pub struct Versions {
    pub tags: Vec<String>,
}

/// How many versions a server names in one answer, which has to stay small.
pub const MOST_VERSIONS: usize = 300;

/// Asks for a file of a version.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WantedFile {
    pub name: String,
    pub tag: String,
    pub sha256: String,
}

/// Refuse the name of a module that no server keeps.
pub fn check_name(name: &str) -> Result<()> {
    check_module_name(name)?;
    if name.len() > LONGEST_NAME {
        bail!("the name of a module can have {LONGEST_NAME} characters");
    }
    if name == EXTRAS {
        bail!(
            "a server cannot have a module {EXTRAS:?}, as only the caravel-extras repository is called that"
        );
    }
    Ok(())
}

pub fn check_tag(tag: &str) -> Result<()> {
    let fine = tag.starts_with(|c: char| c.is_ascii_alphanumeric())
        && tag.len() <= LONGEST_TAG
        && (tag.chars()).all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c));
    if !fine {
        bail!(
            "the tag of a module is made of letters, digits, `.`, `_`, `+` and `-`, such as \"v1.2.0\", not {tag:?}"
        );
    }
    Ok(())
}

/// One spelling only, as files are stored under it.
pub fn check_hash(sha256: &str) -> Result<()> {
    let digit = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if sha256.len() != 64 || !sha256.bytes().all(digit) {
        bail!("{sha256:?} is not a SHA-256 of 64 lowercase digits");
    }
    Ok(())
}

fn check_system(system: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c);
    let fine = system.starts_with(|c: char| c.is_ascii_lowercase())
        && system.len() <= 40
        && system.contains('-')
        && system.chars().all(plain);
    if !fine {
        bail!("{system:?} is not a kind of system, such as linux-x86_64");
    }
    Ok(())
}

impl WantedModule {
    pub fn check(&self) -> Result<()> {
        check_name(&self.name)?;
        check_tag(&self.tag)
    }
}

impl WantedFile {
    pub fn check(&self) -> Result<()> {
        check_name(&self.name)?;
        check_tag(&self.tag)?;
        check_hash(&self.sha256)
    }
}

impl HostedModule {
    /// Refuse anything that is not in its fixed form. `most` is the limit for a binary.
    pub fn check(&self, most: u64) -> Result<()> {
        check_name(&self.name)?;
        check_tag(&self.tag)?;
        if self.artifacts.len() > MOST_SYSTEMS {
            bail!("a module can have binaries for {MOST_SYSTEMS} systems");
        }
        self.artifacts.keys().try_for_each(|s| check_system(s))?;
        for (what, Stored { sha256, size }, most) in self.files().map(|(system, file)| match system
        {
            Some(system) => (format!("the binary for {system}"), file, most),
            None => ("the code".into(), file, MOST_PACKED),
        }) {
            check_hash(sha256)?;
            if *size == 0 || *size > most {
                let most = most as f64 / 1e6;
                bail!("{what} has {size} bytes, and the limit is {most:.0} MB");
            }
        }
        Ok(())
    }

    /// The code, and then the binaries with their systems. This is the order in which they are sent.
    pub fn files(&self) -> impl Iterator<Item = (Option<&str>, &Stored)> {
        let artifacts = self.artifacts.iter();
        std::iter::once((None, &self.code)).chain(artifacts.map(|(s, f)| (Some(s.as_str()), f)))
    }

    pub fn size(&self) -> u64 {
        self.files().map(|(_, file)| file.size).sum()
    }
}

/// `web v1.0.0`.
impl fmt::Display for HostedModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.name, self.tag)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version() -> HostedModule {
        let file = |n: u8| Stored {
            sha256: format!("{n:064x}"),
            size: 5,
        };
        HostedModule {
            name: "web".into(),
            tag: "v1.0.0".into(),
            code: file(1),
            artifacts: [("linux-x86_64".into(), file(2))].into(),
        }
    }

    #[test]
    fn a_version_has_a_fixed_form() {
        version().check(5).unwrap();
        assert!(version().check(4).is_err(), "a binary that is too large");
        let wrong = |change: &dyn Fn(&mut HostedModule)| {
            let mut version = version();
            change(&mut version);
            assert!(version.check(100).is_err(), "{version:?}");
        };
        for name in [
            "",
            "../x",
            "Web",
            "a/b",
            "core",
            "extras",
            ".a",
            "a\n",
            &"a".repeat(65),
        ] {
            wrong(&|v| v.name = name.into());
        }
        for tag in [
            "",
            "../x",
            "a/b",
            ".a",
            "-a",
            "a b",
            "a\n",
            "é",
            &"a".repeat(101),
        ] {
            wrong(&|v| v.tag = tag.into());
        }
        for sha256 in [
            "",
            "../x",
            &"A".repeat(64),
            &"g".repeat(64),
            &"a".repeat(63),
        ] {
            wrong(&|v| v.code.sha256 = sha256.into());
        }
        for system in ["", "../x", "linux", "a-b/c", "-a", "A-b"] {
            wrong(&|v| {
                let file = v.code.clone();
                v.artifacts.insert(system.into(), file);
            });
        }
        wrong(&|v| v.code.size = 0);
        wrong(&|v| v.code.size = MOST_PACKED + 1);
        wrong(&|v| {
            let all = (0..9).map(|n| (format!("linux-a{n}"), v.code.clone()));
            v.artifacts = all.collect();
        });
    }
}
