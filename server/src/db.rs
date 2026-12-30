//! The database. Every query is in this file and those below it, as another database may come later.
//!
//! The server and its command line both open it, so whatever reads and then writes is one
//! transaction. Times are in seconds since 1970, by the clock of the server unless noted.

pub mod command_pages;
pub mod commands;
mod modules;
mod releases;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{FactsOfHost, FactsOfHosts, Fingerprint, PackageInfo};
use caravel_protocol::output;
use caravel_protocol::report::{Mode, Status, Summary};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params,
};
use serde::Serialize;
use time::OffsetDateTime;

pub use self::modules::{Followed, Kept, Outcome, Source};
pub use self::releases::{KeptRelease, NewRelease, PackageFile};
use crate::limits::{Rate, lock};
use crate::packages::Sent;
use crate::rights::{Right, Rights};
use crate::web::oidc::Person;

/// Whether a run changed something or failed, also if the failure was handled.
macro_rules! did_something {
    () => {
        "(status not in ('unchanged', 'would_change') or json_extract(summary, '$.failed') > 0)"
    };
}

/// Made after the tables.
const RUNS_WITH_CHANGES: &str = concat!(
    "create index runs_with_changes on runs (number) where ",
    did_something!()
);

/// Changes with the tables.
const VERSION: i64 = 6;

const TABLES: &str = "
create table hosts (
    number integer primary key,
    -- In its certificate. Random, so that it says nothing and is never used twice.
    id text not null unique,
    name text not null,
    state text not null check (state in ('waiting', 'refused', 'joined')),
    -- SHA-256 of the public key, and of the one that will replace it.
    key text not null unique,
    next_key text unique,
    -- Where it asked to join from.
    address text not null,
    asked_at integer not null,
    joined_at integer,
    seen_at integer not null,
    -- From its last report.
    version text,
    system text,
    facts text,
    -- Hash of its list of packages. Null if it has sent none.
    packages text
) strict;
create unique index one_host_per_name on hosts (name) where state = 'joined';

create table runs (
    number integer primary key,
    host integer not null references hosts on delete cascade,
    -- Chosen by the host, so it only means something together with the host.
    run_id text not null,
    received_at integer not null,
    -- By the clock of the host.
    finished_at integer not null,
    duration_ms integer not null,
    mode text not null,
    status text not null,
    manifest text,
    error text,
    summary text not null,
    -- The resources that are not unchanged, as JSON.
    resources text,
    size integer not null,
    unique (host, run_id)
) strict;
create index runs_by_age on runs (received_at);

-- What is installed on each host, from its last report.
create table packages (
    host integer not null references hosts on delete cascade,
    name text not null,
    version text not null,
    arch text not null,
    primary key (host, name, version, arch)
) strict, without rowid;
create index packages_by_name on packages (name);
create index runs_by_host on runs (host);

-- People who may use the web GUI.
create table admins (
    -- Never used twice, as a command knows the account that it came from by this.
    number integer primary key autoincrement,
    name text not null unique,
    role text not null check (role in ('viewer', 'admin')),
    -- See accounts.rs. Null until it is set.
    password text,
    -- Who this is at the provider of [web.oidc]. Such an account never has a password.
    issuer text,
    subject text,
    -- SHA-256 of the link to set it, which works once.
    link text unique,
    link_until integer,
    seen_at integer,
    unique (issuer, subject)
) strict;

create table sessions (
    -- SHA-256 of what the browser has.
    token text primary key,
    admin integer not null references admins on delete cascade,
    began_at integer not null,
    seen_at integer not null
) strict;

-- For people and programs that ask for something without being a host.
create table tokens (
    name text primary key,
    -- SHA-256 of its secret.
    hash text not null unique,
    made_at integer not null,
    until integer not null,
    used_at integer
) strict;

-- What each token may do. The words are those of `Action` in rights.rs.
create table rights (
    token text not null references tokens on delete cascade,
    action text not null,
    scope text not null,
    primary key (token, action, scope)
) strict, without rowid;

-- What admins did. It only grows, as far as this program goes.
create table audit (
    number integer primary key autoincrement,
    at integer not null,
    who text not null,
    way text not null,
    action text not null,
    target text not null,
    detail text not null
) strict;
create trigger audit_is_not_changed before update on audit
    begin select raise(abort, 'the audit log only grows'); end;
create trigger audit_is_not_shortened before delete on audit
    begin select raise(abort, 'the audit log only grows'); end;
";

/// How many hosts may wait for approval, in all and from one address.
const MOST_WAITING: i64 = 1000;
const MOST_WAITING_EACH: i64 = 100;
/// A host that waits is forgotten when it has not asked for this long.
const FORGET: i64 = 7 * 86400;
/// How much is kept of the runs of one host, whatever the settings say.
const MOST_KEPT: i64 = 64 * 1024 * 1024;

/// How many times in a minute a host may send another list of packages. Each is thousands of rows, and
/// everyone else waits meanwhile.
const MOST_LISTS: u32 = 10;

pub struct Db {
    connection: Mutex<Connection>,
    lists: Rate<i64>,
}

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

/// How long the link to set a password works.
const LINK: i64 = 86400;

/// When a session ends, from the settings.
#[derive(Clone, Copy)]
pub struct Limits {
    /// In any case.
    pub session: Duration,
    /// Without use.
    pub idle: Duration,
}

/// A session that has not ended.
#[derive(PartialEq, Debug)]
pub struct Session {
    pub name: String,
    pub role: Role,
    /// Whether the provider of `[web.oidc]` sent them.
    pub provided: bool,
    /// Until it ends if nobody uses it.
    pub left: Duration,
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

#[derive(
    Serialize,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Debug,
    clap::ValueEnum,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
/// From the one that may do least to the one that may do most.
pub enum Role {
    /// Sees all hosts, and changes nothing
    Viewer,
    /// Also lets hosts in, sees the audit log, and runs commands as root on every host
    Admin,
}

/// Someone who may use the web GUI.
#[derive(Serialize, Debug)]
pub struct Admin {
    pub name: String,
    pub role: Role,
    pub has_password: bool,
    /// Whether they sign in through the provider of `[web.oidc]`.
    pub oidc: bool,
    /// Until when the link to set one works.
    #[serde(with = "time::serde::rfc3339::option")]
    pub link_until: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub seen_at: Option<OffsetDateTime>,
}

/// What became of someone whom the provider sent.
#[derive(PartialEq, Debug)]
pub enum SignedIn {
    Yes,
    /// Nothing that the provider says gives them a role.
    NoRole,
    /// Another account has their name.
    NameTaken,
}

/// An access token.
#[derive(Serialize, Debug)]
pub struct Token {
    pub name: String,
    pub rights: Rights,
    #[serde(with = "time::serde::rfc3339")]
    pub made_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub used_at: Option<OffsetDateTime>,
}

/// Who does something that belongs in the audit log.
#[derive(Clone, Debug)]
pub struct By {
    pub who: String,
    /// `command line`, or `web` or `access token` and the address.
    pub way: String,
}

/// One line of the audit log.
#[derive(Serialize, Clone, Debug)]
pub struct Entry {
    pub number: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    pub who: String,
    pub way: String,
    pub action: String,
    /// What it was done to, such as the name of a host.
    pub target: String,
    pub detail: String,
}

/// Write to the audit log, in the transaction of what is done: one cannot be without the other.
fn note(t: &Transaction, by: &By, action: &str, target: &str, detail: &str) -> Result<()> {
    t.prepare_cached(
        "insert into audit (at, who, way, action, target, detail) values (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![now(), by.who, by.way, action, target, detail])?;
    Ok(())
}

/// The name and the role of the account that somebody from the provider has here.
fn provided(t: &Transaction, issuer: &str, subject: &str) -> Result<Option<(String, Role)>> {
    let query = "select name, role from admins where issuer = ?1 and subject = ?2";
    let found = t.query_row(query, [issuer, subject], |row| {
        Ok((row.get(0)?, role(row, 1)?))
    });
    Ok(found.optional()?)
}

/// The sessions go with the account.
fn lose(t: &Transaction, by: &By) -> Result<()> {
    t.execute("delete from admins where name = ?1", [&by.who])?;
    note(
        t,
        by,
        "lose account",
        "",
        "no role at the provider any more",
    )
}

fn change_role(t: &Transaction, by: &By, old: Role, role: Role, detail: &str) -> Result<()> {
    if old != role {
        let set = "update admins set role = ?2 where name = ?1";
        t.execute(set, params![by.who, word(&role)?])?;
        note(t, by, "change role", "", detail)?;
    }
    Ok(())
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

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

fn seconds(time: Duration) -> i64 {
    i64::try_from(time.as_secs()).unwrap_or(i64::MAX / 2)
}

/// One of the words that JSON has for this value, such as `would_change`.
fn word(value: &impl Serialize) -> Result<String> {
    let value = serde_json::to_value(value)?;
    Ok(value.as_str().context("not a word")?.to_string())
}

fn from_word<T: serde::de::DeserializeOwned>(word: String) -> rusqlite::Result<T> {
    let value = serde_json::from_value(serde_json::Value::String(word));
    value.map_err(broken)
}

fn broken(e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
}

fn moment(seconds: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(seconds).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

fn role(row: &Row, at: usize) -> rusqlite::Result<Role> {
    Ok(match row.get::<_, String>(at)?.as_str() {
        "admin" => Role::Admin,
        _ => Role::Viewer,
    })
}

/// What a token may do. An action that this version does not know gives nothing.
fn rights(connection: &Connection, token: &str) -> rusqlite::Result<Rights> {
    let query = "select action, scope from rights where token = ?1 order by action, scope";
    let mut query = connection.prepare_cached(query)?;
    let rows = query.query_map([token], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut rights = vec![];
    for row in rows {
        let (action, scope) = row?;
        if let Ok(action) = from_word(action) {
            rights.push(Right { action, scope });
        }
    }
    Ok(Rights(rights))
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

/// The fingerprint, from the hash of a key.
fn print_of(key: &str) -> String {
    let print = Fingerprint::parse(key.get(..32).unwrap_or_default());
    print.map(|print| print.to_string()).unwrap_or_default()
}

/// Refuse a network file system. SQLite needs locks and memory that its processes share, which these do not have
/// or only pretend to, and a database that is damaged later is worse than one that does not open.
#[cfg(target_os = "linux")]
fn check_disk(path: &Path) -> Result<()> {
    use nix::sys::statfs::statfs;
    let folder = path.parent().unwrap_or(Path::new("/"));
    let kind = statfs(folder)
        .with_context(|| format!("looking at {}", folder.display()))?
        .filesystem_type();
    // As a number of 32 bits, since its type differs between systems. From linux/magic.h.
    #[allow(clippy::unnecessary_cast)]
    let name = match kind.0 as i64 & 0xffff_ffff {
        0x6969 => "NFS",
        0x517b | 0xff53_4d42 | 0xfe53_4d42 => "SMB",
        0x00c3_6400 => "Ceph",
        0x5346_414f | 0x6b41_4653 => "AFS",
        0x0bd0_0bd0 => "Lustre",
        0x4750_4653 => "GPFS",
        _ => return Ok(()),
    };
    bail!(
        "{} is on a network file system ({name}), where a database can be damaged; `state_dir` must be \
             on a local disk, and only `folder` in [modules] can be a mount",
        folder.display()
    );
}

/// Only Linux says so in this way, and only there is the server used.
#[cfg(not(target_os = "linux"))]
fn check_disk(_: &Path) -> Result<()> {
    Ok(())
}

impl Db {
    /// Open the database, and make it if there is none and `create` is set.
    pub fn open(path: &Path, create: bool) -> Result<Self> {
        check_disk(path)?;
        let open = || -> Result<Connection> {
            // SQLite would let others read it, and gives its other files the same mode.
            if create && !path.exists() {
                output::create_file(path, b"", 0o600)?;
            }
            let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let connection = Connection::open_with_flags(path, flags)?;
            connection.busy_timeout(Duration::from_secs(10))?;
            connection.pragma_update(None, "journal_mode", "wal")?;
            // A power cut can lose the last moments, but not damage anything.
            connection.pragma_update(None, "synchronous", "normal")?;
            connection.pragma_update(None, "foreign_keys", true)?;
            // What is deleted is gone from the file too.
            connection.pragma_update(None, "secure_delete", true)?;
            Ok(connection)
        };
        let connection = open().with_context(|| format!("opening {}", path.display()))?;
        let db = Self {
            connection: Mutex::new(connection),
            lists: Rate::new(MOST_LISTS),
        };
        db.change(|t| {
            let version: i64 = t.pragma_query_value(None, "user_version", |row| row.get(0))?;
            match version {
                VERSION => Ok(()),
                0 => {
                    t.execute_batch(TABLES)?;
                    t.execute_batch(RUNS_WITH_CHANGES)?;
                    t.execute_batch(modules::TABLES)?;
                    t.execute_batch(releases::TABLES)?;
                    t.execute_batch(commands::TABLES)?;
                    Ok(t.pragma_update(None, "user_version", VERSION)?)
                }
                other => bail!("the database is of another version of caravel-server ({other})"),
            }
        })?;
        Ok(db)
    }

    /// Do something in one transaction, which counts only if all of it works.
    fn change<T>(&self, work: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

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

    /// A number that is another one after something else wrote to the database, such as a command. What is written
    /// here does not change it.
    pub fn version_elsewhere(&self) -> Result<i64> {
        let connection = lock(&self.connection);
        Ok(connection.pragma_query_value(None, "data_version", |row| row.get(0))?)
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

    /// Let someone set a password, with a link of which this is the hash. Returns whether the name was free.
    pub fn add_admin(&self, by: &By, name: &str, role: Role, link: &str) -> Result<bool> {
        self.change(|t| {
            let role = word(&role)?;
            let added = t.execute(
                "insert into admins (name, role, link, link_until) values (?1, ?2, ?3, ?4)
                 on conflict (name) do nothing",
                params![name, role, link, now() + LINK],
            )?;
            if added == 1 {
                note(t, by, "add admin", name, &format!("role {role}"))?;
            }
            Ok(added == 1)
        })
    }

    /// Take away the password and all sessions, and give a new link. Returns whether there is such an
    /// admin.
    pub fn reset_admin(&self, by: &By, name: &str, link: &str) -> Result<bool> {
        self.change(|t| {
            let reset = t.execute(
                "update admins set password = null, link = ?2, link_until = ?3
                 where name = ?1 and subject is null",
                params![name, link, now() + LINK],
            )?;
            if reset == 1 {
                t.execute(
                    "delete from sessions where admin in (select number from admins where name = ?1)",
                    [name],
                )?;
                note(t, by, "reset admin", name, "")?;
            }
            Ok(reset == 1)
        })
    }

    pub fn remove_admin(&self, by: &By, name: &str) -> Result<bool> {
        self.change(|t| {
            let removed = t.execute("delete from admins where name = ?1", [name])?;
            if removed == 1 {
                note(t, by, "remove admin", name, "")?;
            }
            Ok(removed == 1)
        })
    }

    pub fn admins(&self) -> Result<Vec<Admin>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(
            "select name, role, password is not null, link_until, seen_at,
                 subject is not null from admins order by name",
        )?;
        let admins = query.query_map([], |row| {
            Ok(Admin {
                name: row.get(0)?,
                role: role(row, 1)?,
                has_password: row.get(2)?,
                oidc: row.get(5)?,
                link_until: row.get::<_, Option<i64>>(3)?.map(moment),
                seen_at: row.get::<_, Option<i64>>(4)?.map(moment),
            })
        })?;
        Ok(admins.collect::<rusqlite::Result<_>>()?)
    }

    /// Whose link this is, if it still works.
    pub fn whose_link(&self, link: &str) -> Result<Option<String>> {
        let query = "select name from admins where link = ?1 and link_until > ?2";
        let connection = lock(&self.connection);
        let name = connection.query_row(query, params![link, now()], |row| row.get(0));
        Ok(name.optional()?)
    }

    /// Set a password with a link, which no longer works after that. Returns whether it did.
    pub fn set_password(&self, by: &By, link: &str, password: &str) -> Result<bool> {
        self.change(|t| {
            let set = t.execute(
                "update admins set password = ?3, link = null, link_until = null
                 where name = ?1 and link = ?2 and link_until > ?4",
                params![by.who, link, password, now()],
            )?;
            if set == 1 {
                note(t, by, "set password", "", "")?;
            }
            Ok(set == 1)
        })
    }

    /// The hash of someone's password, if there is one.
    pub fn password(&self, name: &str) -> Result<Option<String>> {
        let query = "select password from admins where name = ?1";
        let password = lock(&self.connection).query_row(query, [name], |row| row.get(0));
        Ok(password.optional()?.flatten())
    }

    /// Begin a session, if the password that was checked is still the one that counts.
    pub fn sign_in(&self, by: &By, password: &str, token: &str) -> Result<bool> {
        let now = now();
        self.change(|t| {
            let begun = t.execute(
                "insert into sessions (token, admin, began_at, seen_at)
                 select ?3, number, ?4, ?4 from admins where name = ?1 and password = ?2",
                params![by.who, password, token, now],
            )?;
            if begun == 1 {
                t.execute(
                    "update admins set seen_at = ?2 where name = ?1",
                    params![by.who, now],
                )?;
                note(t, by, "sign in", "", "")?;
            }
            Ok(begun == 1)
        })
    }

    /// Begin a session for someone whom the provider sent, with the role that they have there now. Without one, their account goes,
    /// with all its sessions.
    pub fn sign_in_with(
        &self,
        way: String,
        issuer: &str,
        person: &Person,
        token: &str,
    ) -> Result<SignedIn> {
        let Person { subject, name, .. } = person;
        self.change(|t| {
            let known = provided(t, issuer, subject)?;
            let who = known.as_ref().map_or(name, |(name, _)| name).clone();
            let by = By { who, way };
            let Some(role) = person.role else {
                if known.is_some() {
                    lose(t, &by)?;
                }
                return Ok(SignedIn::NoRole);
            };
            let detail = format!("role {}, {subject} at {issuer}", word(&role)?);
            match known {
                None => {
                    let added = t.execute(
                        "insert into admins (name, role, issuer, subject) values (?1, ?2, ?3, ?4)
                         on conflict (name) do nothing",
                        params![by.who, word(&role)?, issuer, subject],
                    )?;
                    if added == 0 {
                        return Ok(SignedIn::NameTaken);
                    }
                    note(t, &by, "get account", "", &detail)?;
                }
                Some((_, old)) => change_role(t, &by, old, role, &detail)?,
            }
            let now = now();
            t.execute(
                "insert into sessions (token, admin, began_at, seen_at)
                 select ?2, number, ?3, ?3 from admins where name = ?1",
                params![by.who, token, now],
            )?;
            let seen = "update admins set seen_at = ?2 where name = ?1";
            t.execute(seen, params![by.who, now])?;
            note(t, &by, "sign in", "", "")?;
            Ok(SignedIn::Yes)
        })
    }

    /// The provider was asked again about someone who is signed in. Their account gets the role that they have there now, or goes
    /// without one. One that was removed here meanwhile does not come back.
    pub fn asked_again(
        &self,
        way: String,
        issuer: &str,
        subject: &str,
        role: Option<Role>,
    ) -> Result<()> {
        self.change(|t| {
            let Some((who, old)) = provided(t, issuer, subject)? else {
                return Ok(());
            };
            let by = By { who, way };
            let Some(role) = role else {
                return lose(t, &by);
            };
            let detail = format!("role {}, {subject} at {issuer}", word(&role)?);
            change_role(t, &by, old, role, &detail)
        })
    }

    /// The provider said no when it was asked again whose session this is. It ends, and so does what they had hosts do.
    pub fn refused(&self, token: &str) -> Result<()> {
        self.change(|t| {
            commands::end_those_of_session(t, token)?;
            t.execute("delete from sessions where token = ?1", [token])?;
            Ok(())
        })
    }

    /// End the sessions of all who came from a provider, as the server only keeps in memory what it needs to ask about them again. If they
    /// came from another provider than this one, what they had hosts do ends too.
    pub fn end_provided(&self, issuer: Option<&str>) -> Result<()> {
        self.change(|t| {
            t.execute(
                "delete from sessions where admin in (select number from admins where issuer is not null)",
                [],
            )?;
            commands::end_those_of_others(t, issuer)
        })
    }

    /// Whose session this is, if it has not ended. `is_use` says whether this look keeps it from ending.
    pub fn session(&self, token: &str, limits: Limits, is_use: bool) -> Result<Option<Session>> {
        let now = now();
        let (longest, idle) = (seconds(limits.session), seconds(limits.idle));
        let connection = lock(&self.connection);
        let found = connection
            .prepare_cached(
                "select a.name, a.role, a.issuer is not null, s.began_at, s.seen_at
                 from sessions s join admins a on a.number = s.admin
                 where s.token = ?1 and s.seen_at > ?2 and s.began_at > ?3",
            )?
            .query_row(params![token, now - idle, now - longest], |row| {
                let (began_at, mut seen_at): (i64, i64) = (row.get(3)?, row.get(4)?);
                let is_old = seen_at < now - 60;
                if is_use {
                    seen_at = now;
                }
                let left = (began_at + longest).min(seen_at + idle) - now;
                let session = Session {
                    name: row.get(0)?,
                    role: role(row, 1)?,
                    provided: row.get(2)?,
                    left: Duration::from_secs(left.try_into().unwrap_or(0)),
                };
                Ok((session, is_old))
            })
            .optional()?;
        let Some((session, is_old)) = found else {
            return Ok(None);
        };
        // Not at every request, as writing is what takes time.
        if is_use && is_old {
            connection.execute(
                "update sessions set seen_at = ?2 where token = ?1",
                params![token, now],
            )?;
        }
        Ok(Some(session))
    }

    /// The hashes of all sessions that have not ended.
    pub fn sessions(&self, limits: Limits) -> Result<HashSet<String>> {
        let now = now();
        let connection = lock(&self.connection);
        let mut query = connection
            .prepare_cached("select token from sessions where seen_at > ?1 and began_at > ?2")?;
        let ends = [now - seconds(limits.idle), now - seconds(limits.session)];
        let all = query.query_map(ends, |row| row.get(0))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    pub fn sign_out(&self, token: &str) -> Result<()> {
        self.change(|t| {
            t.execute("delete from sessions where token = ?1", [token])?;
            Ok(())
        })
    }

    /// Make an access token. Returns until when it works, or nothing if the name is taken.
    pub fn add_token(
        &self,
        by: &By,
        name: &str,
        hash: &str,
        rights: &Rights,
        time: Duration,
    ) -> Result<Option<OffsetDateTime>> {
        self.change(|t| {
            let now = now();
            let until = now.saturating_add(seconds(time));
            let added = t.execute(
                "insert into tokens (name, hash, made_at, until) values (?1, ?2, ?3, ?4)
                 on conflict (name) do nothing",
                params![name, hash, now, until],
            )?;
            if added == 0 {
                return Ok(None);
            }
            for Right { action, scope } in &rights.0 {
                t.execute(
                    "insert into rights (token, action, scope) values (?1, ?2, ?3)",
                    params![name, word(action)?, scope],
                )?;
            }
            let detail = format!("may {rights}, until {}", moment(until).date());
            note(t, by, "add token", name, &detail)?;
            Ok(Some(moment(until)))
        })
    }

    pub fn remove_token(&self, by: &By, name: &str) -> Result<bool> {
        self.change(|t| {
            let removed = t.execute("delete from tokens where name = ?1", [name])?;
            if removed == 1 {
                note(t, by, "remove token", name, "")?;
            }
            Ok(removed == 1)
        })
    }

    pub fn tokens(&self) -> Result<Vec<Token>> {
        let connection = lock(&self.connection);
        let mut query =
            connection.prepare("select name, made_at, until, used_at from tokens order by name")?;
        let tokens = query.query_map([], |row| {
            let name: String = row.get(0)?;
            Ok(Token {
                rights: rights(&connection, &name)?,
                name,
                made_at: moment(row.get(1)?),
                until: moment(row.get(2)?),
                used_at: row.get::<_, Option<i64>>(3)?.map(moment),
            })
        })?;
        Ok(tokens.collect::<rusqlite::Result<_>>()?)
    }

    /// The name of the token with this hash and what it may do, if it still works.
    pub fn enter_with_token(&self, hash: &str) -> Result<Option<(String, Rights)>> {
        let now = now();
        self.change(|t| {
            let query =
                "update tokens set used_at = ?2 where hash = ?1 and until > ?2 returning name";
            let name = t.query_row(query, params![hash, now], |row| row.get(0));
            let name: Option<String> = name.optional()?;
            let Some(name) = name else {
                return Ok(None);
            };
            let rights = rights(t, &name)?;
            Ok(Some((name, rights)))
        })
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

    /// Do something outside the database, and write it to the audit log. If either fails, there is no
    /// entry, or nothing was done.
    pub fn noted<T>(
        &self,
        by: &By,
        action: &str,
        target: &str,
        work: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        self.change(|t| {
            note(t, by, action, target, "")?;
            work()
        })
    }

    /// Write the database as it is now to an empty file, and return the names of the files that its modules need. Others can go on
    /// writing meanwhile, as this only reads. No command waits in the copy.
    pub fn copy(&self, to: &Path) -> Result<HashSet<String>> {
        let context = || format!("copying the database to {}", to.display());
        let name = to.to_str().context("the path is not UTF-8")?;
        lock(&self.connection)
            .execute("vacuum into ?1", [name])
            .with_context(context)?;
        let copy = Connection::open_with_flags(to, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        commands::disarm(&copy)?;
        modules::hashes(&copy).with_context(context)
    }

    /// The audit log, newest first: at most so many entries, and only those before a number.
    pub fn audit(&self, before: Option<i64>, most: u32) -> Result<Vec<Entry>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(
            "select number, at, who, way, action, target, detail from audit
             where number < ?1 order by number desc limit ?2",
        )?;
        let entries = query.query_map(params![before.unwrap_or(i64::MAX), most], |row| {
            Ok(Entry {
                number: row.get(0)?,
                at: moment(row.get(1)?),
                who: row.get(2)?,
                way: row.get(3)?,
                action: row.get(4)?,
                target: row.get(5)?,
                detail: row.get(6)?,
            })
        })?;
        Ok(entries.collect::<rusqlite::Result<_>>()?)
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

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        session: Duration::from_secs(12 * 3600),
        idle: Duration::from_secs(3600),
    };

    fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Db::open(&dir.path().join("x.db"), true).unwrap();
        (dir, db)
    }

    fn ask(db: &Db, name: &str, key: &str, address: &str, trusted: bool) -> Answer {
        db.ask(&Request {
            name,
            key,
            address,
            trusted,
        })
        .unwrap()
    }

    fn by() -> By {
        By {
            who: "anne".into(),
            way: "command line".into(),
        }
    }

    /// A made-up key hash.
    fn key(n: usize) -> String {
        format!("{n:064x}")
    }

    fn report(id: &str, status: Status, resources: usize) -> NewRun {
        NewRun {
            run: Run {
                run_id: id.into(),
                finished_at: OffsetDateTime::now_utc(),
                duration_ms: 1,
                mode: Mode::Apply,
                status,
                manifest: None,
                error: None,
                summary: Summary::default(),
                resources: None,
            },
            resources: Some(format!("[\"{}\"]", "x".repeat(resources))),
            facts: Some("{}".into()),
            version: "1".into(),
            system: None,
            packages: Sent::Unknown,
        }
    }

    #[test]
    fn packages_are_those_of_the_last_list() {
        let (_dir, db) = db();
        for (n, name) in [(1, "web1"), (2, "web2")] {
            ask(&db, name, &key(n), "a", true);
        }
        let web1 = db.named("web1").unwrap()[0].number;
        let web2 = db.named("web2").unwrap()[0].number;
        let mut run = 0;
        let mut send = |host, packages| {
            run += 1;
            let new = NewRun {
                packages,
                ..report(&run.to_string(), Status::Unchanged, 0)
            };
            assert!(db.store(host, &new).unwrap());
        };
        let list = |all: &[(&str, &str)]| Sent::Listed {
            hash: format!("{all:?}"),
            packages: (all.iter())
                .map(|(name, version)| PackageInfo {
                    name: name.to_string(),
                    version: version.to_string(),
                    arch: "all".into(),
                })
                .collect(),
        };
        let of = |number| {
            let name = if number == web1 { "web1" } else { "web2" };
            let all = db.installed(None, |host| host == name).unwrap();
            assert_eq!(all.hosts, [name]);
            let versions = all.found.into_iter().map(|f| f.package.version);
            all.silent.is_empty().then(|| versions.collect::<Vec<_>>())
        };
        let with = |name| {
            let all = db
                .installed(Some(name), |_| true)
                .unwrap()
                .found
                .into_iter();
            all.map(|f| (f.host, f.package.version)).collect::<Vec<_>>()
        };
        assert_eq!(of(web1), None);
        // Two versions at once, as of a kernel.
        send(web1, list(&[("ssl", "1"), ("ssl", "2"), ("sslx", "3")]));
        send(web2, list(&[("ssl", "9")]));
        assert_eq!(of(web1).unwrap(), ["1", "2", "3"]);
        let host = |h: &str, v: &str| (h.to_string(), v.to_string());
        assert_eq!(
            with("ssl"),
            [host("web1", "1"), host("web1", "2"), host("web2", "9")]
        );
        assert_eq!(with("ssl*").len(), 4);
        for none in ["SSL", "ss", "ss?", "[s]sl", "' or 1 --", "%"] {
            assert!(with(none).is_empty(), "{none}");
        }
        send(web1, list(&[("ssl", "2")]));
        assert_eq!(of(web1).unwrap(), ["2"]);
        send(web1, Sent::Unknown);
        assert_eq!(of(web1).unwrap(), ["2"]);
        send(web1, list(&[]));
        assert_eq!(of(web1).unwrap(), Vec::<String>::new());
        send(web1, Sent::Off);
        assert_eq!(of(web1), None);
        // A host that sends another list each time is not listened to for a while.
        for n in 0..20 {
            send(web2, list(&[("ssl", &format!("v{n}"))]));
        }
        assert_eq!(of(web2).unwrap(), ["v8"]);
        // But one that takes its list back always is.
        send(web2, Sent::Off);
        assert_eq!(of(web2), None);
        assert!(with("ssl").is_empty());
        db.remove(&by(), web2).unwrap();
        assert!(with("ssl").is_empty());
    }

    #[test]
    fn who_gets_in() {
        let (_dir, db) = db();
        let (one, two, three) = (key(1), key(2), key(3));
        let Answer::Joined { id, new: true, .. } = ask(&db, "web1", &one, "a", true) else {
            panic!("the key lets a host in");
        };
        // Again, as the answer was lost.
        let again = Answer::Joined {
            id: id.clone(),
            name: "web1".into(),
            new: false,
        };
        assert_eq!(ask(&db, "other", &one, "a", false), again);
        // The name is taken, also for someone with the key.
        assert_eq!(
            ask(&db, "web1", &two, "a", true),
            Answer::Waiting {
                taken: true,
                new: true
            }
        );
        assert_eq!(
            ask(&db, "web1", &two, "a", true),
            Answer::Waiting {
                taken: true,
                new: false
            }
        );
        assert!(db.enter(&id, &two).unwrap().is_none());
        let (number, _) = db.enter(&id, &one).unwrap().unwrap();
        db.store(number, &report("r", Status::Changed, 1)).unwrap();

        let waiting = db.named("web1").unwrap();
        assert!(waiting[1].replaces && waiting[1].state == State::Waiting);
        assert!(db.approve(&by(), waiting[1].number).unwrap());
        assert!(!db.approve(&by(), waiting[1].number).unwrap());
        let hosts = db.hosts().unwrap();
        assert_eq!((hosts.len(), hosts[0].state), (1, State::Managed));
        assert_eq!(
            hosts[0].last_run.as_ref().unwrap().run_id,
            "r",
            "the runs stay"
        );
        assert!(db.enter(&id, &one).unwrap().is_none(), "the old one is out");

        assert_eq!(
            ask(&db, "web3", &three, "a", false),
            Answer::Waiting {
                taken: false,
                new: true
            }
        );
        let number = db.named("web3").unwrap()[0].number;
        assert!(db.refuse(&by(), number).unwrap());
        assert_eq!(ask(&db, "web3", &three, "a", false), Answer::Refused);
        // Whoever has the key now is let in.
        assert!(matches!(
            ask(&db, "web3", &three, "a", true),
            Answer::Joined { .. }
        ));
        assert!(
            !db.refuse(&by(), number).unwrap(),
            "refused one that has joined"
        );
        assert!(db.remove(&by(), number).unwrap());
        assert!(db.named("web3").unwrap().is_empty());
    }

    #[test]
    fn strangers_cannot_fill_the_queue_for_others() {
        let (_dir, db) = db();
        let mut n = 0;
        for address in 0..11 {
            for _ in 0..101 {
                n += 1;
                ask(&db, "x", &key(n), &address.to_string(), false);
            }
        }
        let hosts = db.hosts().unwrap();
        assert_eq!(hosts.len(), 1000);
        let from = |a: &str| hosts.iter().filter(|h| h.address == a).count();
        assert_eq!((from("0"), from("10")), (100, 0));
        assert_eq!(ask(&db, "y", &key(0), "new", false), Answer::Full);
        assert!(matches!(
            ask(&db, "y", &key(0), "new", true),
            Answer::Joined { .. }
        ));
    }

    #[test]
    fn a_new_key_replaces_the_old_one_when_it_is_used() {
        let (_dir, db) = db();
        let Answer::Joined { id, .. } = ask(&db, "a", &key(1), "a", true) else {
            panic!("not in");
        };
        let (number, _) = db.enter(&id, &key(1)).unwrap().unwrap();
        assert!(db.renew(number, &key(2)).unwrap());
        assert!(
            db.enter(&id, &key(1)).unwrap().is_some(),
            "the new one may be lost"
        );
        assert!(db.enter(&id, &key(2)).unwrap().is_some());
        assert!(db.enter(&id, &key(1)).unwrap().is_none());
        // Not a key that somebody has.
        assert!(!db.renew(number, &key(2)).unwrap());
    }

    #[test]
    fn reports_are_kept_once_and_not_for_ever() {
        let (_dir, db) = db();
        ask(&db, "a", &key(1), "a", true);
        ask(&db, "b", &key(2), "a", true);
        let number = |name| db.named(name).unwrap()[0].number;
        let (a, b) = (number("a"), number("b"));
        assert!(db.store(a, &report("1", Status::Changed, 1)).unwrap());
        assert!(!db.store(a, &report("1", Status::Failed, 1)).unwrap());
        // Another host cannot get in the way by using the same ID.
        assert!(db.store(b, &report("1", Status::Unchanged, 1)).unwrap());
        let age = |days: i64| {
            let then = now() - days * 86400;
            lock(&db.connection)
                .execute("update runs set received_at = ?1", [then])
                .unwrap();
            db.clean(
                Duration::from_secs(30 * 86400),
                Duration::from_secs(365 * 86400),
                LIMITS,
            )
            .unwrap();
            (db.runs(a, 9).unwrap().len(), db.runs(b, 9).unwrap().len())
        };
        assert_eq!(age(29), (1, 1));
        assert_eq!(age(31), (1, 0));
        assert_eq!(age(366), (0, 0));

        // Who asked to join and never came back is forgotten, but not a host that was off for a year.
        ask(&db, "c", &key(3), "a", false);
        for (days, there) in [(6, 1), (8, 0)] {
            lock(&db.connection)
                .execute("update hosts set seen_at = ?1", [now() - days * 86400])
                .unwrap();
            db.clean(
                Duration::from_secs(86400),
                Duration::from_secs(86400),
                LIMITS,
            )
            .unwrap();
            assert_eq!(db.named("c").unwrap().len(), there, "{days}");
        }
        assert_eq!(
            (db.named("a").unwrap().len(), db.named("b").unwrap().len()),
            (1, 1)
        );

        for n in 0..70 {
            db.store(a, &report(&n.to_string(), Status::Changed, 1 << 20))
                .unwrap();
        }
        let runs = db.runs(a, 99).unwrap();
        assert_eq!((runs.len(), runs[0].run_id.as_str()), (63, "69"));
    }

    #[test]
    fn a_failure_that_was_handled_is_among_the_changes() {
        let (_dir, db) = db();
        ask(&db, "a", &key(1), "a", true);
        let number = db.named("a").unwrap()[0].number;
        for (id, failed) in [("1", 0), ("2", 1)] {
            let mut report = report(id, Status::Unchanged, 1);
            report.run.summary.failed = failed;
            assert!(db.store(number, &report).unwrap());
        }
        let shown = db.changes(9).unwrap();
        let shown: Vec<_> = shown.iter().map(|(_, run)| run.run_id.as_str()).collect();
        assert_eq!(shown, ["2"]);
        // It is kept as long as the others there.
        let hour = Duration::from_secs(3600);
        let limits = Limits {
            session: hour,
            idle: hour,
        };
        lock(&db.connection)
            .execute("update runs set received_at = received_at - 60", [])
            .unwrap();
        db.clean(Duration::ZERO, hour, limits).unwrap();
        let left = db.runs(number, 9).unwrap();
        let left: Vec<_> = left.iter().map(|run| run.run_id.as_str()).collect();
        assert_eq!(left, ["2"]);
        // The page of the changes stays fast with many runs.
        let plan: String = lock(&db.connection)
            .query_row(
                concat!(
                    "explain query plan select * from runs where ",
                    did_something!(),
                    " order by number desc limit 9"
                ),
                [],
                |row| row.get(3),
            )
            .unwrap();
        assert!(plan.contains("runs_with_changes"), "{plan}");
    }

    #[test]
    fn a_database_of_another_version_is_left_alone() {
        let (dir, db) = db();
        lock(&db.connection)
            .pragma_update(None, "user_version", 99)
            .unwrap();
        drop(db);
        let error = Db::open(&dir.path().join("x.db"), false)
            .map(drop)
            .unwrap_err();
        assert!(error.to_string().contains("another version"), "{error}");
        assert!(Db::open(&dir.path().join("none.db"), false).is_err());
    }

    #[test]
    fn what_admins_do_is_noted_and_stays() {
        let (_dir, db) = db();
        ask(&db, "web1", &key(1), "a", false);
        let number = db.named("web1").unwrap()[0].number;
        assert!(db.refuse(&by(), number).unwrap());
        assert!(!db.refuse(&by(), number).unwrap(), "nothing to note");
        assert!(db.approve(&by(), number).unwrap());
        db.noted(&by(), "rotate psk", "", || Ok(())).unwrap();
        // What did not work is not in there.
        let failed: Result<()> = db.noted(&by(), "x", "", || bail!("no"));
        failed.unwrap_err();
        let log = db.audit(None, 10).unwrap();
        let actions: Vec<&str> = log.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(actions, ["rotate psk", "approve host", "refuse host"]);
        assert_eq!(
            (log[1].who.as_str(), log[1].target.as_str()),
            ("anne", "web1")
        );
        assert_eq!(db.audit(Some(log[1].number), 10).unwrap().len(), 1);
        for sql in ["delete from audit", "update audit set who = 'jack'"] {
            let error = lock(&db.connection)
                .execute(sql, [])
                .unwrap_err()
                .to_string();
            assert!(error.contains("only grows"), "{error}");
        }
    }

    #[test]
    fn links_and_sessions_end() {
        let (_dir, db) = db();
        let anne = by();
        assert!(db.add_admin(&anne, "anne", Role::Admin, "link").unwrap());
        assert!(!db.add_admin(&anne, "anne", Role::Viewer, "other").unwrap());
        let sql = |sql: &str| lock(&db.connection).execute(sql, []).unwrap();
        // Too late.
        sql("update admins set link_until = link_until - 86401");
        assert!(db.whose_link("link").unwrap().is_none());
        assert!(!db.set_password(&anne, "link", "p").unwrap());

        assert!(db.reset_admin(&anne, "anne", "link").unwrap());
        assert_eq!(db.whose_link("link").unwrap().as_deref(), Some("anne"));
        assert!(!db.set_password(&anne, "other", "p").unwrap());
        assert!(db.set_password(&anne, "link", "p").unwrap());
        assert!(!db.set_password(&anne, "link", "q").unwrap(), "used twice");

        assert!(!db.sign_in(&anne, "q", "t").unwrap());
        assert!(db.sign_in(&anne, "p", "t").unwrap());
        let look = |is_use| db.session("t", LIMITS, is_use).unwrap();
        let known = || look(true).is_some();
        assert!(known());
        // Someone who is there all day still has to sign in again.
        sql("update sessions set seen_at = seen_at - 3000");
        // Only looking does not keep it from ending.
        assert_eq!(look(false).unwrap().left.as_secs() / 60, 10);
        assert_eq!(look(false).unwrap().left.as_secs() / 60, 10);
        assert!(known(), "and it counts as seen now");
        assert!(look(false).unwrap().left.as_secs() > 3590);
        sql("update sessions set seen_at = seen_at - 3000, began_at = began_at - 40000");
        assert!(known());
        sql("update sessions set began_at = began_at - 3300");
        assert!(!known());
        assert!(db.sign_in(&anne, "p", "u").unwrap());
        assert_eq!(db.sessions(LIMITS).unwrap(), HashSet::from(["u".into()]));
        let short = Limits {
            idle: Duration::from_secs(300),
            ..LIMITS
        };
        sql("update sessions set seen_at = seen_at - 301 where token = 'u'");
        assert!(db.session("u", short, true).unwrap().is_none());
        assert!(db.session("u", LIMITS, false).unwrap().is_some());
        sql("update sessions set seen_at = seen_at - 3601");
        assert!(db.session("u", LIMITS, true).unwrap().is_none());

        assert!(db.sign_in(&anne, "p", "v").unwrap());
        assert!(db.reset_admin(&anne, "anne", "new").unwrap());
        assert!(
            db.session("v", LIMITS, true).unwrap().is_none(),
            "out at once"
        );
        assert!(!db.sign_in(&anne, "p", "w").unwrap());
        assert!(db.remove_admin(&anne, "anne").unwrap());
        assert!(!db.reset_admin(&anne, "anne", "x").unwrap());
    }
}
