//! Upgrades of Caravel on hosts, by one click or by `caravel-server hosts upgrade`.
//!
//! An upgrade is nothing but a command on the host, `caravel agent upgrade`, so all rules for commands hold for it: see "Commands on hosts"
//! in `docs/dev/SERVER_SECURITY.md`. The host gets the version from here, and checks the signature itself.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use caravel_protocol::commands::{Id, NewCommand, State};
use caravel_protocol::signed::Version;

use crate::db::{Db, Host};

/// It takes the newest version that this server has, and never an older one than the host has.
pub const COMMAND: &str = "caravel agent upgrade";
/// Seconds. A host waits for other programs that install packages, and may have a slow line.
pub const TIMEOUT: u64 = 30 * 60;
/// How long to wait for a host that is offline, also in seconds.
pub const WAIT: u64 = 10 * 60;
/// The first version that has this command as it is.
const FIRST: &str = "0.9.0";

pub fn command(hosts: Vec<String>) -> NewCommand {
    NewCommand {
        command: COMMAND.into(),
        hosts,
        sensitive: false,
        wait: WAIT,
        timeout: TIMEOUT,
    }
}

/// The last time that a host was to upgrade.
pub struct Upgrade {
    pub id: Id,
    pub state: State,
    /// Whether the host has sent a report since, which says what version it has now.
    pub reported: bool,
}

/// What there is to say about the version of a host.
#[derive(PartialEq, Debug)]
pub enum Standing {
    /// Nothing can be done, or has to be.
    Fine,
    Offered(Version),
    Going(Id),
    /// It has still the old version, and can try again.
    Failed(Id, Version),
}

/// What is known about upgrades of all hosts.
pub struct Upgrades {
    newest: Option<Version>,
    last: HashMap<i64, Upgrade>,
    /// Hosts whose Caravel is from no package, so that it cannot replace itself.
    by_hand: HashSet<i64>,
}

impl Upgrades {
    pub fn read(db: &Db) -> Result<Self> {
        let releases = db.releases()?;
        let newest = releases.first();
        Ok(Self {
            newest: newest.and_then(|release| Version::parse(&release.version).ok()),
            last: db.upgrades(COMMAND)?,
            by_hand: db.without_package("caravel")?,
        })
    }

    /// Whether hosts can get Caravel here.
    pub fn has_versions(&self) -> bool {
        self.newest.is_some()
    }

    pub fn of(&self, host: &Host) -> Standing {
        // What a host says may be anything.
        let own = host.version.as_deref().map(Version::parse);
        let (Some(newest), Some(Ok(own)), Ok(first)) = (self.newest, own, Version::parse(FIRST))
        else {
            return Standing::Fine;
        };
        if own >= newest || own < first || self.by_hand.contains(&host.number) {
            return Standing::Fine;
        }
        match self.last.get(&host.number) {
            Some(last) if !last.state.is_final() => Standing::Going(last.id.clone()),
            // The new version says so in its first report.
            Some(last) if last.state == State::Ok && !last.reported => {
                Standing::Going(last.id.clone())
            }
            Some(last) if last.state != State::Ok => Standing::Failed(last.id.clone(), newest),
            _ => Standing::Offered(newest),
        }
    }
}
