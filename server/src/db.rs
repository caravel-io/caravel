//! The database. Every query is in this file and those below it, as another database may come later.
//!
//! The server and its command line both open it, so whatever reads and then writes is one
//! transaction. Times are in seconds since 1970, by the clock of the server unless noted.

/// Whether a run changed something or failed, also if the failure was handled.
macro_rules! did_something {
    () => {
        "(status not in ('unchanged', 'would_change') or json_extract(summary, '$.failed') > 0)"
    };
}

mod accounts;
mod audit;
pub mod command_pages;
pub mod commands;
mod hosts;
mod modules;
mod releases;
mod tokens;

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::output;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use serde::Serialize;
use time::OffsetDateTime;

use self::accounts::role;
pub use self::accounts::{Admin, OpenSession, Session, SignedIn};
use self::audit::note;
pub use self::audit::{
    By, Entry, FAILED_SIGN_IN, Kind, READ_FACTS, SHARED_IDENTITY, START, UPGRADE_SERVER, WRONG_PSK,
    WRONG_TOKEN,
};
use self::hosts::MOST_LISTS;
pub use self::hosts::{Answer, Found, Host, Installed, NewRun, Request, Run, State};
pub use self::modules::{Followed, Kept, Outcome, Source};
pub use self::releases::{KeptRelease, NewRelease, PackageFile};
use self::tokens::TokenRules;
pub use self::tokens::{Token, has_no_end};
use crate::limits::{Rate, lock};
use crate::settings::Settings;

/// Made after the tables.
const RUNS_WITH_CHANGES: &str = concat!(
    "create index runs_with_changes on runs (number) where ",
    did_something!()
);

/// Changes with the tables.
const VERSION: i64 = 7;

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

-- For people and programs that ask for something without being a host. Each belongs to an account, goes with it, and never may do more:
-- see `add_token`, and the trigger `an_account_may_do_less`.
create table tokens (
    number integer primary key,
    admin integer not null references admins on delete cascade,
    name text not null,
    -- SHA-256 of its secret.
    hash text not null unique,
    made_at integer not null,
    until integer not null,
    used_at integer,
    unique (admin, name)
) strict;

-- What each token may do. The words are those of `Action` in rights.rs.
create table rights (
    token integer not null references tokens on delete cascade,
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

pub struct Db {
    connection: Mutex<Connection>,
    lists: Rate<i64>,
    rules: TokenRules,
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
    /// Open the database of these settings.
    pub fn of(settings: &Settings) -> Result<Self> {
        let oidc = settings.web.oidc.as_ref();
        Ok(Self {
            rules: oidc.map(TokenRules::from).unwrap_or_default(),
            ..Self::open(&settings.database(), false)?
        })
    }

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
            rules: TokenRules::default(),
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

    /// Whether this program can use the database that is there. Changes nothing.
    pub fn check(path: &Path) -> Result<()> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = Connection::open_with_flags(path, flags)
            .with_context(|| format!("opening {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(10))?;
        match connection.pragma_query_value(None, "user_version", |row| row.get(0))? {
            VERSION => Ok(()),
            other => bail!("the database is of another version of caravel-server ({other})"),
        }
    }

    /// Do something in one transaction, which counts only if all of it works.
    fn change<T>(&self, work: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut connection = lock(&self.connection);
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = work(&transaction)?;
        transaction.commit()?;
        Ok(result)
    }

    /// A number that is another one after something else wrote to the database, such as a command. What is written
    /// here does not change it.
    pub fn version_elsewhere(&self) -> Result<i64> {
        let connection = lock(&self.connection);
        Ok(connection.pragma_query_value(None, "data_version", |row| row.get(0))?)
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
}

#[cfg(test)]
mod tests {
    use caravel_protocol::messages::PackageInfo;
    use caravel_protocol::report::{Mode, Status, Summary};

    use super::*;
    use crate::packages::Sent;
    use crate::rights::Role;
    use crate::settings::Limits;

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
            who: "blackbeard".into(),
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
    fn nobody_can_fill_the_disk_with_the_audit_log() {
        let (_dir, db) = db();
        let of = |who: &str| By {
            who: who.into(),
            way: "from 192.0.2.1".into(),
        };
        for name in ["blackbeard", "calico"] {
            assert!(db.add_admin(&by(), name, Role::Admin, name).unwrap());
        }
        // Of strangers, all together. Of others, each: whoever tries one name does not hide the tries for another.
        for n in 0..150 {
            let stranger = of(&format!("web{n}"));
            db.happened(&stranger, WRONG_PSK, "", "").unwrap();
            db.happened(&of("blackbeard"), FAILED_SIGN_IN, "", "wrong password")
                .unwrap();
            // Whom the provider knows, and nobody here: they may choose their name there.
            let unknown = of(&format!("mary{n}"));
            db.happened(&unknown, FAILED_SIGN_IN, "", "no role")
                .unwrap();
        }
        db.happened(&of("calico"), FAILED_SIGN_IN, "", "wrong password")
            .unwrap();
        let log = db.audit(None, 1000).unwrap();
        let count = |action: &str, who: &str| {
            let fits = |e: &&Entry| e.action == action && (who.is_empty() || e.who == who);
            log.iter().filter(fits).count()
        };
        assert_eq!(count(WRONG_PSK, ""), 100);
        assert_eq!(count(FAILED_SIGN_IN, "blackbeard"), 100);
        assert_eq!(count(FAILED_SIGN_IN, "calico"), 1);
        assert_eq!(count(FAILED_SIGN_IN, ""), 100 + 1 + 100);
        let last = log.iter().find(|e| e.who == "blackbeard").unwrap();
        assert_eq!(
            last.detail,
            "wrong password (more of this today is only in the journal)"
        );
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
        let failed: Result<()> = db.noted(&by(), "make backup", "", || bail!("no"));
        failed.unwrap_err();
        let log = db.audit(None, 10).unwrap();
        let actions: Vec<&str> = log.iter().map(|e| e.action.as_str()).collect();
        assert_eq!(
            actions,
            ["rotate psk", "approve host", "refuse host", "ask to join"]
        );
        assert_eq!(
            (log[1].who.as_str(), log[1].target.as_str()),
            ("blackbeard", "web1")
        );
        assert_eq!(db.audit(Some(log[1].number), 10).unwrap().len(), 2);
        for sql in ["delete from audit", "update audit set who = 'calico'"] {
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
        let blackbeard = by();
        assert!(
            db.add_admin(&blackbeard, "blackbeard", Role::Admin, "link")
                .unwrap()
        );
        assert!(
            !db.add_admin(&blackbeard, "blackbeard", Role::Viewer, "other")
                .unwrap()
        );
        let sql = |sql: &str| lock(&db.connection).execute(sql, []).unwrap();
        // Too late.
        sql("update admins set link_until = link_until - 86401");
        assert!(db.whose_link("link").unwrap().is_none());
        assert!(!db.set_password(&blackbeard, "link", "p").unwrap());

        assert!(db.reset_admin(&blackbeard, "blackbeard", "link").unwrap());
        assert_eq!(
            db.whose_link("link").unwrap().as_deref(),
            Some("blackbeard")
        );
        assert!(!db.set_password(&blackbeard, "other", "p").unwrap());
        assert!(db.set_password(&blackbeard, "link", "p").unwrap());
        assert!(
            !db.set_password(&blackbeard, "link", "q").unwrap(),
            "used twice"
        );

        assert!(!db.sign_in(&blackbeard, "q", "t").unwrap());
        assert!(db.sign_in(&blackbeard, "p", "t").unwrap());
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
        assert!(db.sign_in(&blackbeard, "p", "u").unwrap());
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

        assert!(db.sign_in(&blackbeard, "p", "v").unwrap());
        assert!(db.reset_admin(&blackbeard, "blackbeard", "new").unwrap());
        assert!(
            db.session("v", LIMITS, true).unwrap().is_none(),
            "out at once"
        );
        assert!(!db.sign_in(&blackbeard, "p", "w").unwrap());
        assert!(db.remove_admin(&blackbeard, "blackbeard").unwrap());
        assert!(!db.reset_admin(&blackbeard, "blackbeard", "x").unwrap());
    }
}
