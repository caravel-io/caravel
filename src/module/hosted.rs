//! Using a module that a `caravel-server` keeps. What it is made of is in `caravel_protocol::module`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::PORT;
use caravel_protocol::module::{
    HostedModule, WantedFile, WantedModule, check_hash, check_name, check_tag,
};
use caravel_protocol::package::{self, MOST_PACKED};
use caravel_protocol::release::LIMIT;
use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::git::cache;
use super::lock::LOCK_FILE;
use super::release;
use crate::config::Server;
use crate::project::CONFIG_FILE;
use crate::resource::common::sha256_hex;
use crate::uplink::modules::Connection;

/// The `caravel-server` of this project or module. These commands use it, unless `--server` names another one:
///
/// - `caravel validate` checks the code for the hosts of this server.
/// - `caravel command` runs commands on them.
/// - `caravel module add` finds modules there by their name.
/// - `caravel module publish` sends versions of a module there.
///
/// This is for the computers of people and for CI. The server of a host is in its [`config.toml`](config-toml.md). In a public repository, everyone can read this name.
///
/// ```toml
/// [server]
/// host = "caravel.example.org"
/// ```
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct At {
    /// Name or IP address of the server. It must be one of the `names` in its `server.toml`.
    pub host: String,
    /// Port of the server. Defaults to `9140`.
    #[serde(default = "usual_port")]
    #[schemars(with = "Option<u16>")]
    pub port: u16,
}

pub fn usual_port() -> u16 {
    PORT
}

fn is_usual(port: &u16) -> bool {
    *port == PORT
}

impl At {
    pub fn new(host: String, port: Option<u16>) -> Result<Self> {
        let at = Self {
            host,
            port: port.unwrap_or(PORT),
        };
        at.server().map(|_| at)
    }

    /// To talk to it, as someone who is not a host there.
    pub fn server(&self) -> Result<Server> {
        let server = Server {
            host: self.host.clone(),
            port: self.port,
            package_info: false,
            orchestration: false,
        };
        server.check()?;
        Ok(server)
    }
}

/// Its name, with the port if that is not the usual one.
impl fmt::Display for At {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.server() {
            Ok(server) if self.port != PORT => f.write_str(&server.address()),
            _ => f.write_str(&self.host),
        }
    }
}

/// How every command names a server.
#[derive(Args, Clone)]
pub struct Named {
    /// Name or IP address of the caravel-server, instead of the one in Caravel.toml
    #[arg(long, value_name = "SERVER")]
    pub server: Option<String>,
    /// With --server, its port, if it is not 9140
    #[arg(long, value_name = "PORT", requires = "server")]
    pub port: Option<u16>,
}

impl Named {
    /// The server that was named, if one was.
    pub fn at(self) -> Result<Option<At>> {
        let port = self.port;
        self.server.map(|host| At::new(host, port)).transpose()
    }

    /// The server to ask: the one that was named, or else that of the project.
    pub fn or(self, project: Option<&At>) -> Result<Server> {
        if let Some(at) = self.at()? {
            return at.server();
        }
        let project = project.with_context(|| {
            format!(
                "there is no [server] in {CONFIG_FILE}; add it, with its `host`, or use --server"
            )
        })?;
        project
            .server()
            .with_context(|| format!("[server] in {CONFIG_FILE}"))
    }
}

/// A version on a server, as `Caravel.toml` names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub at: At,
    pub tag: String,
}

/// The same in `Caravel.lock`, with the hashes of what is used.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub server: String,
    #[serde(default = "usual_port", skip_serializing_if = "is_usual")]
    pub port: u16,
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

impl Pin {
    pub fn new(at: At, tag: String) -> Result<Self> {
        at.server()?;
        check_tag(&tag)?;
        Ok(Self { at, tag })
    }

    /// Ask the server which versions of this module it has.
    pub fn tags(&self, name: &str) -> Result<Vec<String>> {
        check_name(name)?;
        let found = Connection::open(&self.at.server()?)?.versions(name)?;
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
        let found = Connection::open(&self.at.server()?)?.find(&wanted)?;
        found.check(LIMIT)?;
        if found.name != name || found.tag != self.tag {
            bail!("{} answered with another module: {found}", self.at);
        }
        Ok(Locked::of(&found, &self.at))
    }
}

impl Locked {
    /// What `Caravel.lock` has for a version on this server.
    pub fn of(module: &HostedModule, at: &At) -> Self {
        let artifacts = module.artifacts.iter();
        Self {
            server: at.host.clone(),
            port: at.port,
            tag: module.tag.clone(),
            sha256: module.code.sha256.clone(),
            artifacts: artifacts
                .map(|(s, f)| (s.clone(), f.sha256.clone()))
                .collect(),
        }
    }

    pub fn at(&self) -> At {
        At {
            host: self.server.clone(),
            port: self.port,
        }
    }

    /// Refuse what is not `wanted`. `run` is what to do about it.
    pub fn fits(&self, name: &str, wanted: &Pin, run: &str) -> Result<()> {
        if self.at() != wanted.at {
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
        Connection::open(&self.at().server()?)?.get(&wanted, most, to)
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
                self.at(),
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
        let at = |host: &str, port| At::new(host.into(), port);
        let shown = |host, port| at(host, port).unwrap().to_string();
        assert_eq!(shown("a.example.org", None), "a.example.org");
        assert_eq!(shown("a", Some(7000)), "a:7000");
        assert_eq!(shown("fd00::1", None), "fd00::1");
        assert_eq!(shown("fd00::1", Some(7000)), "[fd00::1]:7000");
        for bad in ["", "https://a", "a:", "a:7000", "a/b", "[a", "[fd00::1]"] {
            assert!(at(bad, None).is_err(), "{bad}");
        }
        assert!(at("a", Some(0)).is_err());
    }
}
