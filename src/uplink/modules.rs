//! Gets modules from a server, and publishes them there.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::module::{HostedModule, Versions, WantedFile, WantedModule, WantedVersions};

use super::access::Access;
use super::client::Failure;
use crate::command;
use crate::config::Server;
use crate::module::git::LOCK_FILE;

/// How often to ask a server that is busy, as it is when a whole fleet wants a new version at once.
const TRIES: u64 = 20;

/// Ask again while the server has no place, a little later each time and not all hosts at once.
pub(super) fn patiently<T>(mut ask: impl FnMut() -> Result<T, Failure>) -> Result<T> {
    let own = u64::from(std::process::id() % 1000);
    let mut tries = 1;
    loop {
        match ask() {
            Err(Failure::Refused(429 | 503, _)) if tries < TRIES => {
                command::pause(Duration::from_millis(500 * tries.min(8) + own))?;
                tries += 1;
            }
            result => return Ok(result?),
        }
    }
}

/// A server that keeps modules, and how to show it who this is.
pub struct Connection {
    server: Server,
    access: Access,
    /// Fingerprint of its CA.
    ca: String,
}

impl Connection {
    /// `known` is the fingerprint of its CA in `Caravel.lock`, if the project has used this server before.
    pub fn open(server: &Server, known: Option<&str>) -> Result<Self> {
        let opened = Self::with(server, Access::to(server)?)?;
        let Self { ca, .. } = &opened;
        let address = server.address();
        match known {
            Some(known) if known != ca => bail!(
                "{address} is another server than the one in {LOCK_FILE}: the fingerprint of its CA is {ca}, and not {known}"
            ),
            None if !opened.access.ca()?.1 => {
                say!("{address} is new to this project; the fingerprint of its CA is {ca}");
            }
            _ => {}
        }
        Ok(opened)
    }

    fn with(server: &Server, access: Access) -> Result<Self> {
        Ok(Self {
            ca: access.ca()?.0.to_string(),
            server: server.clone(),
            access,
        })
    }

    pub fn ca(&self) -> &str {
        &self.ca
    }

    /// To publish, which no host may do.
    pub fn with_token(server: &Server) -> Result<Self> {
        Self::with(server, Access::with_token(server)?)
    }

    fn what(&self, name: &str, tag: &str) -> String {
        let address = self.server.address();
        format!("asking {address} for the module {name} {tag}")
    }

    pub fn find(&self, wanted: &WantedModule) -> Result<HostedModule> {
        let body = serde_json::to_vec(wanted)?;
        patiently(|| {
            let client = self.access.client(&self.server)?;
            client.ask_as(self.access.token(), "modules/find", &body)
        })
        .with_context(|| self.what(&wanted.name, &wanted.tag))
    }

    pub fn versions(&self, name: &str) -> Result<Versions> {
        let body = serde_json::to_vec(&WantedVersions { name: name.into() })?;
        patiently(|| {
            let client = self.access.client(&self.server)?;
            client.ask_as(self.access.token(), "modules/versions", &body)
        })
        .with_context(|| self.what(name, "and its versions"))
    }

    /// Download a file of at most so many bytes. The caller compares its hash.
    pub fn get(&self, wanted: &WantedFile, most: u64, to: &Path) -> Result<()> {
        let body = serde_json::to_vec(wanted)?;
        patiently(|| {
            let client = self.access.client(&self.server)?;
            client.download(self.access.token(), "modules/get", &body, most, to)
        })
        .with_context(|| self.what(&wanted.name, &wanted.tag))
    }

    /// Publish a version, with its package and the binaries in the order of their systems. Returns whether it
    /// is new: if not, the very same one was there.
    pub fn publish(&self, new: &HostedModule, code: &[u8], artifacts: &[PathBuf]) -> Result<bool> {
        let head = serde_json::to_vec(new)?;
        let publish = || -> Result<bool> {
            // First without the files, so that a no is an answer and not a broken connection.
            let client = self.access.client(&self.server)?;
            let token = self.access.token();
            if !client.ask_as::<bool>(token, "modules/offer", &head)? {
                return Ok(false);
            }
            let length = u32::try_from(head.len())?.to_be_bytes();
            let start = [&length, &head[..], code].concat();
            let mut body: Box<dyn Read> = Box::new(Cursor::new(start));
            for file in artifacts {
                let file =
                    fs::File::open(file).with_context(|| format!("reading {}", file.display()))?;
                body = Box::new(body.chain(file));
            }
            // The server may have ended the first connection meanwhile.
            let client = self.access.client(&self.server)?;
            Ok(client.upload(token, "modules/publish", &mut body)?)
        };
        publish().with_context(|| format!("publishing {new} on {}", self.server.address()))
    }
}
