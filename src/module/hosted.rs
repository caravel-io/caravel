//! Modules that a `caravel-server` keeps.
//!
//! A version is a package with the code, and a binary for each system if there is code in Rust. `Caravel.lock` has
//! the SHA-256 of each, which is what decides: the server only stores them. The server uses the first half of
//! this file too. `docs/dev/SERVER_SECURITY.md` has the rules.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use super::git::cache;
use super::package::{self, MOST_PACKED};
use super::release;
use super::{EXTRAS, check_module_name};
use crate::config::Server;
use crate::resource::common::sha256_hex;
use crate::uplink::modules::Connection;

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
            "a tag on a server is made of letters, digits, `.`, `_`, `+` and `-`, such as \"v1.2.0\", not {tag:?}"
        );
    }
    Ok(())
}

/// One spelling only, as files are stored under it.
fn check_hash(sha256: &str) -> Result<()> {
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

// --- for those who use a module ---------------------------------------------

/// A version on a server, as `Caravel.toml` names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    /// Its name or address, with the port if it is not the usual one.
    pub server: String,
    pub tag: String,
}

/// The same in `Caravel.lock`, with the hashes of what is used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub server: String,
    pub tag: String,
    /// SHA-256 of the package with the code.
    pub sha256: String,
    /// SHA-256 of its binary for each kind of system, if it has code in Rust.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub artifacts: BTreeMap<String, String>,
}

/// Such as `v1.0.0 (3f1c2ab)`.
impl fmt::Display for Locked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.tag, super::git::short(&self.sha256))
    }
}

/// The server at `name` or `name:port`.
pub fn server_at(address: &str) -> Result<Server> {
    let (host, port) = match address.strip_prefix('[').and_then(|a| a.split_once(']')) {
        Some((host, "")) => (host, None),
        Some((host, rest)) => (host, Some(rest.strip_prefix(':').unwrap_or("-"))),
        None => match address.split_once(':') {
            Some((host, port)) if !port.contains(':') => (host, Some(port)),
            _ => (address, None),
        },
    };
    let wrong =
        || format!("server must be a name such as \"caravel.example.org\", not {address:?}");
    let port = match port {
        Some(port) => port.parse().ok().with_context(wrong)?,
        None => crate::protocol::PORT,
    };
    let server = Server {
        host: host.into(),
        port,
        package_info: false,
    };
    server.check().with_context(wrong)?;
    Ok(server)
}

impl Pin {
    pub fn new(server: String, tag: String) -> Result<Self> {
        server_at(&server)?;
        check_tag(&tag)?;
        Ok(Self { server, tag })
    }

    /// Ask the server for the hashes of this version.
    pub fn resolve(&self, name: &str) -> Result<Locked> {
        let wanted = WantedModule {
            name: name.into(),
            tag: self.tag.clone(),
        };
        wanted.check()?;
        let found = Connection::open(&server_at(&self.server)?)?.find(&wanted)?;
        found.check(release::LIMIT)?;
        if found.name != name || found.tag != self.tag {
            bail!("{} answered with another module: {found}", self.server);
        }
        Ok(Locked::of(&found, &self.server))
    }
}

impl Locked {
    /// What `Caravel.lock` has for a version on this server.
    pub fn of(module: &HostedModule, server: &str) -> Self {
        let artifacts = module.artifacts.iter();
        Self {
            server: server.into(),
            tag: module.tag.clone(),
            sha256: module.code.sha256.clone(),
            artifacts: artifacts
                .map(|(s, f)| (s.clone(), f.sha256.clone()))
                .collect(),
        }
    }

    pub fn check(&self) -> Result<()> {
        check_tag(&self.tag)?;
        check_hash(&self.sha256)?;
        self.artifacts.values().try_for_each(|sha| check_hash(sha))
    }

    fn get(&self, name: &str, sha256: &str, most: u64, to: &Path) -> Result<()> {
        let wanted = WantedFile {
            name: name.into(),
            tag: self.tag.clone(),
            sha256: sha256.into(),
        };
        wanted.check()?;
        Connection::open(&server_at(&self.server)?)?.get(&wanted, most, to)
    }

    /// The folder with the code, which is downloaded if it is not there yet.
    pub fn folder(&self, name: &str) -> Result<PathBuf> {
        self.check()?;
        let cache = cache()?.join("packages");
        let folder = cache.join(&self.sha256);
        if folder.is_dir() {
            return Ok(folder);
        }
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&cache)
            .with_context(|| format!("creating {}", cache.display()))?;
        let new = release::new_folder(&cache)?;
        let file = new.path().join("package");
        self.get(name, &self.sha256, MOST_PACKED, &file)?;
        // What is unpacked is the very bytes that were compared.
        let packed = fs::read(&file)?;
        let found = sha256_hex(&packed);
        if found != self.sha256 {
            bail!(
                "the code from {} is not what {} says: its sha256 is {found}, not {}",
                self.server,
                super::git::LOCK_FILE,
                self.sha256
            );
        }
        let code = new.path().join("code");
        fs::create_dir(&code)?;
        package::unpack(&packed, &code)?;
        // A folder with this name is trusted to hold all of it, also after a power cut.
        nix::unistd::sync();
        match fs::rename(&code, &folder) {
            // Another run was first.
            Err(_) if folder.is_dir() => {}
            result => result.with_context(|| format!("creating {}", folder.display()))?,
        }
        Ok(folder)
    }

    /// The binary for `system`, which is downloaded if it is not there yet.
    pub fn program(&self, name: &str, base: &Path, sha256: &str) -> Result<PathBuf> {
        release::kept(base, sha256, |to| {
            self.get(name, sha256, release::LIMIT, to)
        })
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

    #[test]
    fn addresses_of_servers() {
        let at = |address| server_at(address).map(|s| (s.host, s.port));
        assert_eq!(at("a.example.org").unwrap(), ("a.example.org".into(), 9140));
        assert_eq!(at("a:7000").unwrap(), ("a".into(), 7000));
        assert_eq!(at("fd00::1").unwrap(), ("fd00::1".into(), 9140));
        assert_eq!(at("[fd00::1]:7000").unwrap(), ("fd00::1".into(), 7000));
        for bad in [
            "",
            "https://a",
            "a:",
            "a:x",
            "a:0",
            "a/b",
            "[a",
            "[fd00::1]7",
            "a:99999",
        ] {
            assert!(at(bad).is_err(), "{bad}");
        }
    }
}
