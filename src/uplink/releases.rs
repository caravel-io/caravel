//! Gets versions of Caravel from the server of this host.

use std::path::Path;

use anyhow::{Context as _, Result};
use caravel_protocol::signed::Version;

use super::client::{Client, Trust};
use super::identity::Identity;
use super::modules::patiently;
use crate::config::Server;

pub struct Releases {
    client: Client,
    address: String,
}

impl Releases {
    /// As the host that this is, which has places of its own there.
    pub fn open(state: &Path, server: &Server) -> Result<Self> {
        let identity = Identity::read(state)?.filter(|identity| identity.certificate.is_some());
        let identity = identity.context("this host has not joined its server yet")?;
        Ok(Self {
            client: Client::new(server, Trust::Joined(&identity))?,
            address: server.address(),
        })
    }

    /// Download a file of a version. The caller checks it.
    pub fn get(&self, version: Version, name: &str, most: u64, to: &Path) -> Result<()> {
        patiently(|| {
            self.client
                .fetch(&format!("releases/{version}/{name}"), most, to)
        })
        .with_context(|| format!("asking {} for {name}", self.address))
    }
}
