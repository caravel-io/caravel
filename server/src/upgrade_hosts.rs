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

/// Whether a host can get another version from here.
#[derive(PartialEq, Debug)]
pub enum Fit {
    Yes(Version),
    /// It has the newest one that is here, or a newer one.
    UpToDate(Version),
    /// Why it cannot.
    No(String),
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

    /// For the web GUI and the command line alike.
    pub fn fit(&self, host: &Host) -> Fit {
        let no = |why: &str| Fit::No(why.into());
        let (Some(newest), Ok(first)) = (self.newest, Version::parse(FIRST)) else {
            return no("the server has no versions of Caravel");
        };
        // What a host says may be anything.
        let own = host.version.as_deref().map(Version::parse);
        let Some(Ok(own)) = own else {
            return no("it has not reported its version yet");
        };
        if own >= newest {
            Fit::UpToDate(own)
        } else if own < first {
            Fit::No(format!("it has {own}, which cannot be upgraded from here"))
        } else if self.by_hand.contains(&host.number) {
            no("its Caravel is not from a package")
        } else {
            Fit::Yes(newest)
        }
    }

    pub fn of(&self, host: &Host) -> Standing {
        let Fit::Yes(newest) = self.fit(host) else {
            return Standing::Fine;
        };
        match self.last.get(&host.number) {
            Some(last) if !last.state.is_final() => Standing::Going(last.id.clone()),
            // The new version says so in its first report.
            Some(last) if last.state == State::Ok && !last.reported => {
                Standing::Going(last.id.clone())
            }
            Some(last) => match last.state {
                // Nothing went wrong on the host.
                State::Ok | State::Canceled | State::Expired => Standing::Offered(newest),
                _ => Standing::Failed(last.id.clone(), newest),
            },
            None => Standing::Offered(newest),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::OffsetDateTime;

    use crate::db::State as Joining;

    fn host(number: i64, version: Option<&str>) -> Host {
        Host {
            number,
            version: version.map(Into::into),
            name: "web1".into(),
            state: Joining::Managed,
            id: "id".into(),
            fingerprint: String::new(),
            replaces: false,
            address: String::new(),
            asked_at: OffsetDateTime::UNIX_EPOCH,
            joined_at: None,
            seen_at: OffsetDateTime::UNIX_EPOCH,
            online: None,
            system: None,
            last_run: None,
        }
    }

    #[test]
    fn what_can_be_upgraded_and_how_the_last_time_went() {
        let version = |text: &str| Version::parse(text).unwrap();
        let mut upgrades = Upgrades {
            newest: Some(version("1.2.0")),
            last: HashMap::new(),
            by_hand: HashSet::from([2]),
        };
        for (number, has, wanted) in [
            (1, Some("0.9.0"), Ok(version("1.2.0"))),
            (1, Some("1.2.0"), Err("")),
            (1, Some("1.3.0"), Err("")),
            (2, Some("1.2.0"), Err("")),
            (2, Some("0.9.0"), Err("not from a package")),
            (1, Some("0.8.0"), Err("it has 0.8.0, which cannot")),
            (1, Some("x"), Err("not reported")),
            (1, None, Err("not reported")),
        ] {
            match (upgrades.fit(&host(number, has)), wanted) {
                (Fit::Yes(to), Ok(wanted)) => assert_eq!(to, wanted),
                (Fit::UpToDate(own), Err("")) => assert_eq!(own, version(has.unwrap())),
                (Fit::No(why), Err(part)) if !part.is_empty() => {
                    assert!(why.contains(part), "{why}")
                }
                (fit, wanted) => panic!("{has:?}: {fit:?}, not {wanted:?}"),
            }
        }
        for state in State::ALL {
            let last = Upgrade {
                id: Id::parse(&"0".repeat(32)).unwrap(),
                state,
                reported: true,
            };
            upgrades.last.insert(1, last);
            let word = match upgrades.of(&host(1, Some("0.9.0"))) {
                Standing::Fine => "fine",
                Standing::Offered(_) => "offered",
                Standing::Going(_) => "going",
                Standing::Failed(..) => "failed",
            };
            let wanted = match state {
                State::Waiting | State::Running => "going",
                State::Ok | State::Canceled | State::Expired => "offered",
                State::Failed | State::TimedOut | State::Refused | State::Unknown => "failed",
            };
            assert_eq!(word, wanted, "{state:?}");
        }
    }
}
