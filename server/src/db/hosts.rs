//! Hosts and how they join, their runs, and the packages on them.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use anyhow::Result;
use caravel_protocol::messages::{FactsOfHost, FactsOfHosts, Fingerprint, PackageInfo};
use caravel_protocol::output::plain;
use caravel_protocol::report::{Mode, Status, Summary};
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::audit::{self, By, note, note_some};
use super::{Db, broken, from_word, moment, now, seconds, word};
use crate::limits::lock;
use crate::packages::Sent;
use crate::settings::Limits;

/// How many hosts may wait for approval, in all and from one address.
const MOST_WAITING: i64 = 1000;
const MOST_WAITING_EACH: i64 = 100;

/// A host that waits is forgotten when it has not asked for this long.
const FORGET: i64 = 7 * 86400;

/// How much is kept of the runs of one host, whatever the settings say.
const MOST_KEPT: i64 = 64 * 1024 * 1024;

/// How many times in a minute a host may send another list of packages. Each is thousands of rows, and
/// everyone else waits meanwhile.
pub(super) const MOST_LISTS: u32 = 10;

/// A package, and a host that has it.
#[derive(Serialize)]
pub struct Found {
    pub host: String,
    #[serde(flatten)]
    pub package: PackageInfo,
}

/// What some hosts have installed.
pub struct Installed {
    pub found: Vec<Found>,
    /// The hosts that were asked about, by name.
    pub hosts: Vec<String>,
    /// Those of them that have sent no list, so nothing is known about them.
    pub silent: Vec<String>,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Refused,
    /// It has joined, which is what the database calls it.
    Managed,
}

#[derive(Serialize, Clone, Debug)]
pub struct Host {
    #[serde(skip)]
    pub number: i64,
    pub name: String,
    pub state: State,
    pub id: String,
    /// Of its public key.
    pub fingerprint: String,
    /// Another host has joined under this name, and approving this one replaces that.
    pub replaces: bool,
    pub address: String,
    #[serde(with = "time::serde::rfc3339")]
    pub asked_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub joined_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub seen_at: OffsetDateTime,
    /// Whether it is connected at this moment. The database does not know: see [`crate::online::mark`].
    pub online: Option<bool>,
    pub version: Option<String>,
    pub system: Option<String>,
    pub last_run: Option<Run>,
}

/// One run, by what the host says about it.
#[derive(Serialize, Clone, Debug)]
pub struct Run {
    pub run_id: String,
    #[serde(with = "time::serde::rfc3339")]
    pub finished_at: OffsetDateTime,
    pub duration_ms: u64,
    pub mode: Mode,
    pub status: Status,
    pub manifest: Option<String>,
    pub error: Option<String>,
    pub summary: Summary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<serde_json::Value>,
}

/// A report, checked and cut to what is kept.
pub struct NewRun {
    pub run: Run,
    /// As JSON.
    pub resources: Option<String>,
    /// None if there were too many. Those from before stay.
    pub facts: Option<String>,
    pub version: String,
    pub system: Option<String>,
    pub packages: Sent,
}

/// Someone who asks to join, and has the private key to `key`.
pub struct Request<'a> {
    pub name: &'a str,
    pub key: &'a str,
    pub address: &'a str,
    /// Whether it also has the pre-shared key.
    pub trusted: bool,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Joined {
        id: String,
        name: String,
        new: bool,
    },
    Waiting {
        taken: bool,
        new: bool,
    },
    Refused,
    /// Too many wait already.
    Full,
}

/// The columns of a host with its last run, for [`host`].
const HOSTS: &str = "
select h.number, h.name, h.state, h.id, h.key, h.address, h.asked_at, h.joined_at, h.seen_at,
    h.version, h.system,
    h.state != 'joined' and exists (
        select 1 from hosts o where o.name = h.name and o.state = 'joined'),
    r.run_id, r.finished_at, r.duration_ms, r.mode, r.status, r.manifest, r.error, r.summary, null
from hosts h left join runs r on r.number = (select max(number) from runs where host = h.number)";

fn host(row: &Row) -> rusqlite::Result<Host> {
    let key: String = row.get(4)?;
    Ok(Host {
        number: row.get(0)?,
        name: row.get(1)?,
        state: match row.get::<_, String>(2)?.as_str() {
            "joined" => State::Managed,
            "refused" => State::Refused,
            _ => State::Waiting,
        },
        id: row.get(3)?,
        fingerprint: print_of(&key),
        address: row.get(5)?,
        asked_at: moment(row.get(6)?),
        joined_at: row.get::<_, Option<i64>>(7)?.map(moment),
        seen_at: moment(row.get(8)?),
        online: None,
        version: row.get(9)?,
        system: row.get(10)?,
        replaces: row.get(11)?,
        last_run: match row.get::<_, Option<String>>(12)? {
            Some(_) => Some(run(row, 12)?),
            None => None,
        },
    })
}

/// A run, from the nine columns that begin at `at`.
fn run(row: &Row, at: usize) -> rusqlite::Result<Run> {
    let resources: Option<String> = row.get(at + 8)?;
    Ok(Run {
        run_id: row.get(at)?,
        finished_at: moment(row.get(at + 1)?),
        duration_ms: row.get::<_, i64>(at + 2)?.unsigned_abs(),
        mode: from_word(row.get(at + 3)?)?,
        status: from_word(row.get(at + 4)?)?,
        manifest: row.get(at + 5)?,
        error: row.get(at + 6)?,
        summary: serde_json::from_str(&row.get::<_, String>(at + 7)?).map_err(broken)?,
        resources: match resources {
            Some(text) => Some(serde_json::from_str(&text).map_err(broken)?),
            None => None,
        },
    })
}

/// A package, from the three columns that begin at `at`.
fn package(row: &Row, at: usize) -> rusqlite::Result<PackageInfo> {
    Ok(PackageInfo {
        name: row.get(at)?,
        version: row.get(at + 1)?,
        arch: row.get(at + 2)?,
    })
}

/// The name and fingerprint of a host, if it is in this state.
fn whom(t: &Transaction, number: i64, state: &str) -> Result<Option<(String, String)>> {
    let query = format!("select name, key from hosts where number = ?1 and {state}");
    let found = t.query_row(&query, [number], |row| Ok((row.get(0)?, row.get(1)?)));
    let found: Option<(String, String)> = found.optional()?;
    Ok(found.map(|(name, key)| (name, print_of(&key))))
}

/// What a host does itself.
fn by_host(t: &Transaction, number: i64) -> Result<By> {
    let who = t.query_row(
        "select name from hosts where number = ?1",
        [number],
        |row| row.get(0),
    )?;
    Ok(By {
        who,
        way: "agent".into(),
    })
}

/// A host joined with the pre-shared key, or waits for an admin.
fn note_join(t: &Transaction, request: &Request) -> Result<()> {
    let (action, how) = match request.trusted {
        true => ("join", "pre-shared key, "),
        false => (audit::ASK_TO_JOIN, ""),
    };
    let by = By {
        who: request.name.into(),
        way: format!("{how}from {}", request.address),
    };
    let print = format!("fingerprint {}", print_of(request.key));
    note_some(t, &by, action, "", &print)
}

/// The fingerprint, from the hash of a key.
fn print_of(key: &str) -> String {
    let print = Fingerprint::parse(key.get(..32).unwrap_or_default());
    print.map(|print| print.to_string()).unwrap_or_default()
}

impl Db {
    /// Someone asks to join, for the first time or again.
    pub fn ask(&self, request: &Request) -> Result<Answer> {
        let Request {
            name,
            key,
            address,
            trusted,
        } = *request;
        let now = now();
        self.change(|t| {
            let known = t
                .prepare_cached("select number, id, name, state from hosts where key = ?1")?
                .query_row([key], |row| {
                    let state: String = row.get(3)?;
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get(1)?,
                        row.get::<_, String>(2)?,
                        state,
                    ))
                })
                .optional()?;
            if let Some((_, id, name, state)) = &known
                && state == "joined"
            {
                // It did not get the answer the last time.
                let (id, name): (&String, _) = (id, name.clone());
                return Ok(Answer::Joined {
                    id: id.clone(),
                    name,
                    new: false,
                });
            }
            let taken: bool = t
                .prepare_cached(
                    "select exists (select 1 from hosts where name = ?1 and state = 'joined')",
                )?
                .query_row([name], |row| row.get(0))?;
            let joins = trusted && !taken;
            let (state, joined_at) = match joins {
                true => ("joined", Some(now)),
                false => ("waiting", None),
            };
            if let Some((number, id, old, state)) = known {
                t.execute(
                    "update hosts set seen_at = ?2 where number = ?1",
                    params![number, now],
                )?;
                // The name was free after all, or it has the pre-shared key now.
                if joins && old == name {
                    t.execute(
                        "update hosts set state = 'joined', joined_at = ?2 where number = ?1",
                        params![number, now],
                    )?;
                    note_join(t, request)?;
                    return Ok(Answer::Joined {
                        id,
                        name: old,
                        new: true,
                    });
                }
                return Ok(match state.as_str() {
                    "refused" => Answer::Refused,
                    _ => Answer::Waiting { taken, new: false },
                });
            }
            if !joins {
                let (all, mine): (i64, i64) = t.query_row(
                    "select count(*), count(*) filter (where address = ?1) from hosts
                     where state != 'joined'",
                    [address],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                // Those with the key are few, and must not be locked out by others.
                if !trusted && (all >= MOST_WAITING || mine >= MOST_WAITING_EACH) {
                    return Ok(Answer::Full);
                }
            }
            let id = uuid::Uuid::new_v4().to_string();
            t.execute(
                "insert into hosts (id, name, state, key, address, asked_at, joined_at, seen_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6)",
                params![id, name, state, key, address, now, joined_at],
            )?;
            note_join(
                t,
                &Request {
                    trusted: joins,
                    ..*request
                },
            )?;
            Ok(match joins {
                true => Answer::Joined {
                    id,
                    name: name.into(),
                    new: true,
                },
                false => Answer::Waiting { taken, new: true },
            })
        })
    }

    /// Whose request this is: the host that joined with this ID and key. Its new key counts from the
    /// moment it is used, and the old one no longer does.
    pub fn enter(&self, id: &str, key: &str) -> Result<Option<(i64, String)>> {
        let now = now();
        self.change(|t| {
            let found = t
                .prepare_cached(
                    "select number, name, key = ?2 from hosts
                     where id = ?1 and state = 'joined' and (key = ?2 or next_key = ?2)",
                )?
                .query_row([id, key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .optional()?;
            let Some((number, name, current)) = found else {
                return Ok(None);
            };
            let current: bool = current;
            let update = match current {
                true => "update hosts set seen_at = ?2 where number = ?1",
                false => {
                    "update hosts set seen_at = ?2, key = next_key, next_key = null
                     where number = ?1"
                }
            };
            t.prepare_cached(update)?.execute(params![number, now])?;
            Ok(Some((number, name)))
        })
    }

    /// The hashes of the keys that count now, for the ID of each host that has joined.
    pub fn keys(&self) -> Result<HashMap<String, Vec<String>>> {
        let connection = lock(&self.connection);
        let mut hosts = connection
            .prepare_cached("select id, key, next_key from hosts where state = 'joined'")?;
        let keys = hosts.query_map([], |row| {
            let next: Option<String> = row.get(2)?;
            let keys = [Some(row.get(1)?), next].into_iter().flatten().collect();
            Ok((row.get(0)?, keys))
        })?;
        Ok(keys.collect::<rusqlite::Result<_>>()?)
    }

    /// Let a host use another key soon. Returns whether there is such a host, and the key is new.
    pub fn renew(&self, number: i64, key: &str) -> Result<bool> {
        self.change(|t| {
            let known: bool = t.query_row(
                "select exists (select 1 from hosts where key = ?1)",
                [key],
                |row| row.get(0),
            )?;
            if known {
                return Ok(false);
            }
            let changed = t.execute(
                "update hosts set next_key = ?2 where number = ?1 and state = 'joined'",
                params![number, key],
            )?;
            if changed == 1 {
                let by = by_host(t, number)?;
                note_some(
                    t,
                    &by,
                    "renew certificate",
                    "",
                    &format!("fingerprint {}", print_of(key)),
                )?;
            }
            Ok(changed == 1)
        })
    }

    /// Every host, those that wait first.
    pub fn hosts(&self) -> Result<Vec<Host>> {
        let connection = lock(&self.connection);
        let sql = format!("{HOSTS} order by h.state = 'joined', h.name, h.number");
        let mut query = connection.prepare(&sql)?;
        let hosts = query.query_map([], host)?;
        Ok(hosts.collect::<rusqlite::Result<_>>()?)
    }

    /// Those with this name: at most one has joined, and others may wait.
    pub fn named(&self, name: &str) -> Result<Vec<Host>> {
        let connection = lock(&self.connection);
        let sql = format!("{HOSTS} where h.name = ?1 order by h.state != 'joined', h.number");
        let mut query = connection.prepare(&sql)?;
        let hosts = query.query_map([name], host)?;
        Ok(hosts.collect::<rusqlite::Result<_>>()?)
    }

    pub fn facts(&self, number: i64) -> Result<Option<serde_json::Value>> {
        let connection = lock(&self.connection);
        let query = "select facts from hosts where number = ?1";
        let facts: Option<String> = connection.query_row(query, [number], |row| row.get(0))?;
        Ok(facts
            .map(|facts| serde_json::from_str(&facts))
            .transpose()?)
    }

    /// The last runs of a host, newest first, with what changed.
    pub fn runs(&self, number: i64, most: u32) -> Result<Vec<Run>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(
            "select run_id, finished_at, duration_ms, mode, status, manifest, error, summary,
                 resources
             from runs where host = ?1 order by number desc limit ?2",
        )?;
        let runs = query.query_map(params![number, most], |row| run(row, 0))?;
        Ok(runs.collect::<rusqlite::Result<_>>()?)
    }

    /// The facts of hosts that have joined, by name, from the first after `after`. Stops once there are
    /// more than so many bytes, and says whether it did.
    pub fn facts_of(
        &self,
        fits: impl Fn(&str) -> bool,
        after: &str,
        most: usize,
    ) -> Result<FactsOfHosts<String>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(
            "select name, facts from hosts where state = 'joined' and name > ?1 order by name",
        )?;
        let mut rows = query.query([after])?;
        let (mut hosts, mut size) = (vec![], 0);
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            if !fits(&name) {
                continue;
            }
            if size > most {
                return Ok(FactsOfHosts { hosts, more: true });
            }
            let facts: Option<String> = row.get(1)?;
            size += name.len() + facts.as_ref().map_or(0, String::len) + 50;
            hosts.push(FactsOfHost { name, facts });
        }
        Ok(FactsOfHosts { hosts, more: false })
    }

    /// The last runs of all hosts that changed something or failed, newest first, with the name of the host.
    pub fn changes(&self, most: u32) -> Result<Vec<(String, Run)>> {
        let connection = lock(&self.connection);
        // Very long lists are only on the page of the host.
        let mut query = connection.prepare(concat!(
            "select r.run_id, r.finished_at, r.duration_ms, r.mode, r.status, r.manifest, r.error,
                 r.summary, case when length(r.resources) < 100000 then r.resources end, h.name
             from (select * from runs where ",
            did_something!(),
            " order by number desc limit ?1) r join hosts h on h.number = r.host
             order by r.number desc"
        ))?;
        let runs = query.query_map([most], |row| Ok((row.get(9)?, run(row, 0)?)))?;
        Ok(runs.collect::<rusqlite::Result<_>>()?)
    }

    /// The fingerprint of the host with this number.
    pub fn fingerprint(&self, number: i64) -> Result<Option<String>> {
        let query = "select key from hosts where number = ?1";
        let key = lock(&self.connection).query_row(query, [number], |row| row.get::<_, String>(0));
        Ok(key.optional()?.map(|key| print_of(&key)))
    }

    /// Let a host in. One with the same name is replaced: its certificate no longer counts, and its
    /// runs go on under the new one.
    pub fn approve(&self, by: &By, number: i64) -> Result<bool> {
        let now = now();
        self.change(|t| {
            let Some((name, print)) = whom(t, number, "state != 'joined'")? else {
                return Ok(false);
            };
            let query = "select number from hosts where name = ?1 and state = 'joined'";
            let old: Option<i64> = t.query_row(query, [&name], |row| row.get(0)).optional()?;
            if let Some(old) = old {
                t.execute("update runs set host = ?2 where host = ?1", [old, number])?;
                t.execute("delete from hosts where number = ?1", [old])?;
            }
            t.execute(
                "update hosts set state = 'joined', joined_at = ?2 where number = ?1",
                params![number, now],
            )?;
            let detail = match old {
                Some(_) => format!("fingerprint {print}, replaces the host of this name"),
                None => format!("fingerprint {print}"),
            };
            note(t, by, "approve host", &name, &detail)?;
            Ok(true)
        })
    }

    pub fn refuse(&self, by: &By, number: i64) -> Result<bool> {
        self.change(|t| {
            let Some((name, print)) = whom(t, number, "state = 'waiting'")? else {
                return Ok(false);
            };
            t.execute(
                "update hosts set state = 'refused' where number = ?1",
                [number],
            )?;
            note(t, by, "refuse host", &name, &format!("fingerprint {print}"))?;
            Ok(true)
        })
    }

    /// Forget a host and its runs.
    pub fn remove(&self, by: &By, number: i64) -> Result<bool> {
        self.change(|t| {
            let Some((name, print)) = whom(t, number, "true")? else {
                return Ok(false);
            };
            t.execute("delete from hosts where number = ?1", [number])?;
            note(t, by, "remove host", &name, &format!("fingerprint {print}"))?;
            Ok(true)
        })
    }

    /// Keep a report, once. Returns whether it is new.
    pub fn store(&self, host: i64, new: &NewRun) -> Result<bool> {
        let NewRun {
            run,
            resources,
            facts,
            version,
            system,
            packages,
        } = new;
        let summary = serde_json::to_string(&run.summary)?;
        let lengths =
            [&run.error, &run.manifest, resources].map(|t| t.as_ref().map_or(0, String::len));
        // About what a row takes, without its texts.
        let size = 200 + summary.len() + lengths.iter().sum::<usize>();
        let now = now();
        self.change(|t| {
            let added = t
                .prepare_cached(
                    "insert into runs (host, run_id, received_at, finished_at, duration_ms, mode,
                         status, manifest, error, summary, resources, size)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                     on conflict do nothing",
                )?
                .execute(params![
                    host,
                    run.run_id,
                    now,
                    run.finished_at.unix_timestamp(),
                    i64::try_from(run.duration_ms).unwrap_or(i64::MAX),
                    word(&run.mode)?,
                    word(&run.status)?,
                    run.manifest,
                    run.error,
                    summary,
                    resources,
                    i64::try_from(size)?,
                ])?;
            if added == 0 {
                return Ok(false);
            }
            let old: Option<String> = t
                .prepare_cached("select version from hosts where number = ?1")?
                .query_row([host], |row| row.get(0))?;
            if let Some(old) = old
                && old != *version
            {
                let detail = format!("from {} to {}", plain(&old, 40), plain(version, 40));
                note_some(t, &by_host(t, host)?, "change version", "", &detail)?;
            }
            t.prepare_cached(
                "update hosts set facts = coalesce(?2, facts), version = ?3, system = coalesce(?4, system) where number = ?1",
            )?
            .execute(params![host, facts, version, system])?;
            self.store_packages(t, host, packages)?;
            // Everything older than what fits.
            t.prepare_cached(
                "delete from runs where host = ?1 and number <= (
                     select number from (
                         select number, sum(size) over (order by number desc) as total
                         from runs where host = ?1)
                     where total > ?2 order by number desc limit 1)",
            )?
            .execute(params![host, MOST_KEPT])?;
            Ok(true)
        })
    }

    /// Replace the list of packages of a host, if it is another one than before.
    fn store_packages(&self, t: &Transaction, host: i64, sent: &Sent) -> Result<()> {
        let nothing = BTreeSet::new();
        let (hash, packages) = match sent {
            Sent::Unknown => return Ok(()),
            Sent::Off => (None, &nothing),
            Sent::Listed { hash, packages } => (Some(hash), packages),
        };
        let old: Option<String> = t
            .prepare_cached("select packages from hosts where number = ?1")?
            .query_row([host], |row| row.get(0))?;
        if old.as_ref() == hash {
            return Ok(());
        }
        // The list of a later report is then taken, as each has the whole one.
        if hash.is_some() {
            if self.lists.is_over(&host) {
                return Ok(());
            }
            self.lists.count(host);
        }
        t.execute("delete from packages where host = ?1", [host])?;
        let mut insert = t.prepare_cached(
            "insert into packages (host, name, version, arch) values (?1, ?2, ?3, ?4)",
        )?;
        for PackageInfo {
            name,
            version,
            arch,
        } in packages
        {
            insert.execute(params![host, name, version, arch])?;
        }
        t.execute(
            "update hosts set packages = ?2 where number = ?1",
            params![host, hash],
        )?;
        Ok(())
    }

    /// The packages of the wanted hosts that have this name, or all of them. In a name, `*` stands for any
    /// text.
    pub fn installed(
        &self,
        name: Option<&str>,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Installed> {
        // The other signs of `glob` stand for themselves.
        let pattern = name.map(|name| name.replace('[', "[[]").replace('?', "[?]"));
        let connection = lock(&self.connection);
        let mut query = connection.prepare(
            "select number, name, packages is not null from hosts where state = 'joined' order by name",
        )?;
        let all = query.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
            ))
        })?;
        let (mut found, mut hosts, mut silent) = (vec![], vec![], vec![]);
        let mut query = connection.prepare(
            "select name, version, arch from packages
             where host = ?1 and (?2 is null or name glob ?2) order by name, version, arch",
        )?;
        for host in all {
            let (number, name, has_list): (i64, _, _) = host?;
            if !wanted(&name) {
                continue;
            }
            if !has_list {
                silent.push(name.clone());
            }
            for package in query.query_map(params![number, pattern], |row| package(row, 0))? {
                found.push(Found {
                    host: name.clone(),
                    package: package?,
                });
            }
            hosts.push(name);
        }
        Ok(Installed {
            found,
            hosts,
            silent,
        })
    }

    /// Remove what is older than the settings say, and hosts that no longer ask to join.
    pub fn clean(
        &self,
        keep_unchanged: Duration,
        keep_changes: Duration,
        limits: Limits,
    ) -> Result<()> {
        let now = now();
        let something = did_something!();
        self.change(|t| {
            t.execute(
                &format!("delete from runs where received_at < ?1 and not {something}"),
                [now.saturating_sub(seconds(keep_unchanged))],
            )?;
            t.execute(
                &format!("delete from runs where received_at < ?1 and {something}"),
                [now.saturating_sub(seconds(keep_changes))],
            )?;
            t.execute(
                "delete from hosts where state != 'joined' and seen_at < ?1",
                [now - FORGET],
            )?;
            t.execute(
                "delete from sessions where seen_at <= ?1 or began_at <= ?2",
                [now - seconds(limits.idle), now - seconds(limits.session)],
            )?;
            Ok(())
        })
    }
}
