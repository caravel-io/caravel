//! Using a module that a `caravel-server` keeps. What it is made of is in `caravel_protocol::module`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::module::{
    HostedModule, WantedFile, WantedModule, check_hash, check_name, check_tag,
};
use caravel_protocol::package::{self, MOST_PACKED};
use caravel_protocol::release::LIMIT;
use serde::{Deserialize, Serialize};

use super::git::cache;
use super::lock::LOCK_FILE;
use super::release;
use crate::config::Server;
use crate::project::CONFIG_FILE;
use crate::resource::common::sha256_hex;
use crate::uplink::modules::Connection;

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
        None => caravel_protocol::messages::PORT,
    };
    let server = Server {
        host: host.into(),
        port,
        package_info: false,
        orchestration: false,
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

    /// Ask the server which versions of this module it has.
    pub fn tags(&self, name: &str) -> Result<Vec<String>> {
        check_name(name)?;
        let found = Connection::open(&server_at(&self.server)?)?.versions(name)?;
        found.tags.iter().try_for_each(|tag| check_tag(tag))?;
        Ok(found.tags)
    }

    /// Ask the server for the hashes of this version.
    pub fn resolve(&self, name: &str) -> Result<Locked> {
        let wanted = WantedModule {
            name: name.into(),
            tag: self.tag.clone(),
        };
        wanted.check()?;
        let found = Connection::open(&server_at(&self.server)?)?.find(&wanted)?;
        found.check(LIMIT)?;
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

    /// Refuse what is not `wanted`. `run` is what to do about it.
    pub fn fits(&self, name: &str, wanted: &Pin, run: &str) -> Result<()> {
        if self.server != wanted.server {
            bail!("{name} has another server in {CONFIG_FILE} than in {LOCK_FILE}; {run}");
        }
        if self.tag != wanted.tag {
            bail!(
                "{name} is {} in {CONFIG_FILE} but {} in {LOCK_FILE}; {run}",
                wanted.tag,
                self.tag
            );
        }
        self.check()
            .with_context(|| format!("{name} in {LOCK_FILE}"))
    }

    fn check(&self) -> Result<()> {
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
                LOCK_FILE,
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
        release::kept(base, sha256, |to| self.get(name, sha256, LIMIT, to))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
