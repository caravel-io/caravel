//! The queries about modules. The files are in a folder: see [`crate::modules::store`].

use std::collections::{BTreeMap, HashSet};

use anyhow::Result;
use caravel_protocol::module::{HostedModule, Stored};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::{By, Db, moment, note, now};
use crate::limits::lock;

pub const TABLES: &str = "
-- Versions of modules. One that was removed keeps its row and its hashes, so that nobody can put another
-- one in its place.
create table modules (
    number integer primary key,
    name text not null,
    tag text not null,
    published_at integer not null,
    -- A person on the server, or an access token.
    published_by text not null,
    -- The repository and the commit, if the server got it there.
    git text,
    commit_id text,
    -- When someone last downloaded the code.
    fetched_at integer,
    removed_at integer,
    unique (name, tag)
) strict;

create table module_files (
    module integer not null references modules on delete cascade,
    -- Empty for the code.
    system text not null,
    sha256 text not null,
    size integer not null,
    primary key (module, system)
) strict, without rowid;

-- Repositories to get new versions from.
create table followed (
    name text primary key,
    git text not null,
    checked_at integer,
    -- Why that did not work, the last time.
    error text
) strict;

-- The mark of the folder with the files, in one row.
create table store (
    id text not null
) strict;
";

/// The most versions, counting removed ones. A small one takes little space, but each is some rows.
const MOST_VERSIONS: i64 = 10_000;

/// Where the server got a version by itself.
#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Source {
    pub git: String,
    pub commit: String,
}

/// A version that the server has, or had.
#[derive(Serialize, Clone, Debug)]
pub struct Kept {
    #[serde(skip)]
    pub number: i64,
    #[serde(flatten)]
    pub module: HostedModule,
    #[serde(with = "time::serde::rfc3339")]
    pub published_at: OffsetDateTime,
    pub published_by: String,
    pub source: Option<Source>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub fetched_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub removed_at: Option<OffsetDateTime>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Followed {
    pub name: String,
    pub git: String,
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    pub error: Option<String>,
}

/// What comes of publishing a version.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    New,
    /// The very same one is there.
    Same,
    /// The HTTP status, and why not.
    No(u16, String),
}

const COLUMNS: &str =
    "select number, name, tag, published_at, published_by, git, commit_id, fetched_at,
    removed_at from modules";

fn kept(connection: &Connection, row: &Row) -> rusqlite::Result<Kept> {
    let number: i64 = row.get(0)?;
    let mut files = connection
        .prepare_cached("select system, sha256, size from module_files where module = ?1")?;
    let files = files.query_map([number], |row| {
        let size = row.get::<_, i64>(2)?.unsigned_abs();
        Ok((
            row.get(0)?,
            Stored {
                sha256: row.get(1)?,
                size,
            },
        ))
    })?;
    let mut artifacts: BTreeMap<String, Stored> = files.collect::<rusqlite::Result<_>>()?;
    let code = artifacts.remove("");
    let source = match (row.get(5)?, row.get(6)?) {
        (Some(git), Some(commit)) => Some(Source { git, commit }),
        _ => None,
    };
    Ok(Kept {
        number,
        module: HostedModule {
            name: row.get(1)?,
            tag: row.get(2)?,
            code: code.ok_or(rusqlite::Error::QueryReturnedNoRows)?,
            artifacts,
        },
        published_at: moment(row.get(3)?),
        published_by: row.get(4)?,
        source,
        fetched_at: row.get::<_, Option<i64>>(7)?.map(moment),
        removed_at: row.get::<_, Option<i64>>(8)?.map(moment),
    })
}

fn version(connection: &Connection, name: &str, tag: &str) -> Result<Option<Kept>> {
    let query = format!("{COLUMNS} where name = ?1 and tag = ?2");
    let found = connection.query_row(&query, [name, tag], |row| kept(connection, row));
    Ok(found.optional()?)
}

/// What would come of publishing this now. `most` is how much all modules may take.
fn judge(
    connection: &Connection,
    new: &HostedModule,
    most: u64,
) -> Result<(Outcome, Option<Kept>)> {
    let before = version(connection, &new.name, &new.tag)?;
    if let Some(before) = &before {
        let same = before.module == *new;
        match before.removed_at {
            None if same => return Ok((Outcome::Same, None)),
            Some(_) if same => {}
            None => {
                let why = format!(
                    "the server has {new} already, with other files; a version is never replaced, so \
                     publish a new one"
                );
                return Ok((Outcome::No(409, why), None));
            }
            Some(at) => {
                let why = format!(
                    "{new} was removed from the server on {}, and had other files; a version is never \
                     replaced, so publish a new one",
                    at.date()
                );
                return Ok((Outcome::No(409, why), None));
            }
        }
    }
    let count: i64 = connection.query_row("select count(*) from modules", [], |row| row.get(0))?;
    if before.is_none() && count >= MOST_VERSIONS {
        let why = format!("the server has {MOST_VERSIONS} versions of modules, which is the limit");
        return Ok((Outcome::No(507, why), None));
    }
    if !fits(connection, new.files().map(|(_, file)| file), most)? {
        return Ok((Outcome::No(507, FULL.into()), None));
    }
    Ok((Outcome::New, before))
}

/// Why something does not fit.
pub(super) const FULL: &str = "there is no space left for modules on the server; `size` in [modules] of its server.toml is the limit";

/// Whether these files fit too, not counting those that are there. `most` is for everything in the folder.
pub(super) fn fits<'a>(
    connection: &Connection,
    files: impl Iterator<Item = &'a Stored>,
    most: u64,
) -> Result<bool> {
    let there = hashes(connection)?;
    let more: u64 = files
        .filter(|file| !there.contains(&file.sha256))
        .map(|file| file.size)
        .sum();
    Ok(used(connection)?.saturating_add(more) <= most)
}

/// The files that some version of a module or of Caravel needs.
pub(super) fn hashes(connection: &Connection) -> Result<HashSet<String>> {
    let mut query = connection.prepare_cached(
        "select f.sha256 from module_files f join modules m on m.number = f.module where m.removed_at is null
         union select sha256 from release_files",
    )?;
    let hashes = query.query_map([], |row| row.get(0))?;
    Ok(hashes.collect::<rusqlite::Result<_>>()?)
}

/// The space that they take. One that several versions have is there once.
fn used(connection: &Connection) -> Result<u64> {
    let query = "select coalesce(sum(size), 0) from (
        select f.sha256, f.size from module_files f join modules m on m.number = f.module where m.removed_at is null
        union select sha256, size from release_files)";
    let used: i64 = connection.query_row(query, [], |row| row.get(0))?;
    Ok(used.unsigned_abs())
}

fn insert(t: &Transaction, by: &By, new: &HostedModule, source: Option<&Source>) -> Result<()> {
    let (git, commit) = source.map(|s| (&s.git, &s.commit)).unzip();
    let number: i64 = t.query_row(
        "insert into modules (name, tag, published_at, published_by, git, commit_id)
         values (?1, ?2, ?3, ?4, ?5, ?6) returning number",
        params![new.name, new.tag, now(), by.who, git, commit],
        |row| row.get(0),
    )?;
    for (system, file) in new.files() {
        t.execute(
            "insert into module_files (module, system, sha256, size) values (?1, ?2, ?3, ?4)",
            params![
                number,
                system.unwrap_or_default(),
                file.sha256,
                i64::try_from(file.size)?
            ],
        )?;
    }
    Ok(())
}

impl Db {
    /// The mark that the folder with the files must have, if there is a folder.
    pub fn store_id(&self) -> Result<Option<String>> {
        let query = "select id from store";
        let id = lock(&self.connection).query_row(query, [], |row| row.get(0));
        Ok(id.optional()?)
    }

    /// Set that mark, for the first time.
    pub fn set_store_id(&self, id: &str) -> Result<()> {
        self.change(|t| {
            t.execute("delete from store", [])?;
            t.execute("insert into store (id) values (?1)", [id])?;
            Ok(())
        })
    }

    /// What would come of publishing this now.
    pub fn may_publish(&self, new: &HostedModule, most: u64) -> Result<Outcome> {
        Ok(judge(&lock(&self.connection), new, most)?.0)
    }

    /// Add a version, whose files are in place.
    pub fn publish(
        &self,
        by: &By,
        new: &HostedModule,
        source: Option<&Source>,
        most: u64,
    ) -> Result<Outcome> {
        self.change(|t| {
            let (outcome, before) = judge(t, new, most)?;
            if outcome != Outcome::New {
                return Ok(outcome);
            }
            match before {
                // One that was removed, and is the same.
                Some(before) => {
                    let query = "update modules set removed_at = null where number = ?1";
                    t.execute(query, [before.number])?;
                }
                None => insert(t, by, new, source)?,
            }
            let from = match source {
                Some(Source { git, commit }) => format!("from {git}, commit {commit}, "),
                None => String::new(),
            };
            let detail = format!("{from}sha256 of the code {}", new.code.sha256);
            note(t, by, "publish module", &new.to_string(), &detail)?;
            Ok(outcome)
        })
    }

    /// A version, also if it was removed.
    pub fn module(&self, name: &str, tag: &str) -> Result<Option<Kept>> {
        version(&lock(&self.connection), name, tag)
    }

    /// All versions, or those of one module: by name, and the newest first. Also those that were removed.
    pub fn modules(&self, name: Option<&str>) -> Result<Vec<Kept>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(&format!(
            "{COLUMNS} where ?1 is null or name = ?1 order by name, published_at desc, number desc"
        ))?;
        let found = query.query_map([name], |row| kept(&connection, row))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// The tags of a module that were not removed, the last one that was published first.
    pub fn module_tags(&self, name: &str, most: usize) -> Result<Vec<String>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(
            "select tag from modules where name = ?1 and removed_at is null
             order by published_at desc, number desc limit ?2",
        )?;
        let found = query.query_map((name, i64::try_from(most)?), |row| row.get(0))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub fn space_of_modules(&self) -> Result<u64> {
        used(&lock(&self.connection))
    }

    /// The files that must be in the folder.
    pub fn module_files(&self) -> Result<HashSet<String>> {
        hashes(&lock(&self.connection))
    }

    /// Note that someone downloaded the code of a version.
    pub fn module_fetched(&self, number: i64) -> Result<()> {
        let query = "update modules set fetched_at = ?2 where number = ?1";
        lock(&self.connection).execute(query, params![number, now()])?;
        Ok(())
    }

    /// Whether it was there.
    pub fn remove_module(&self, by: &By, name: &str, tag: &str) -> Result<bool> {
        self.change(|t| {
            let removed = t.execute(
                "update modules set removed_at = ?3
                 where name = ?1 and tag = ?2 and removed_at is null",
                params![name, tag, now()],
            )?;
            if removed == 1 {
                note(t, by, "remove module", &format!("{name} {tag}"), "")?;
            }
            Ok(removed == 1)
        })
    }

    /// Follow a repository. Returns the address that was followed before.
    pub fn follow(&self, by: &By, name: &str, git: &str) -> Result<Option<String>> {
        self.change(|t| {
            let query = "select git from followed where name = ?1";
            let before = t.query_row(query, [name], |row| row.get(0)).optional()?;
            t.execute(
                "insert into followed (name, git) values (?1, ?2)
                 on conflict (name) do update set git = ?2, checked_at = null, error = null",
                [name, git],
            )?;
            note(t, by, "follow module", name, git)?;
            Ok(before)
        })
    }

    pub fn unfollow(&self, by: &By, name: &str) -> Result<bool> {
        self.change(|t| {
            let removed = t.execute("delete from followed where name = ?1", [name])?;
            if removed == 1 {
                note(t, by, "unfollow module", name, "")?;
            }
            Ok(removed == 1)
        })
    }

    pub fn followed(&self) -> Result<Vec<Followed>> {
        let connection = lock(&self.connection);
        let mut query = connection
            .prepare("select name, git, checked_at, error from followed order by name")?;
        let followed = query.query_map([], |row| {
            Ok(Followed {
                name: row.get(0)?,
                git: row.get(1)?,
                checked_at: row.get::<_, Option<i64>>(2)?.map(moment),
                error: row.get(3)?,
            })
        })?;
        Ok(followed.collect::<rusqlite::Result<_>>()?)
    }

    /// Note how it went to look for new versions.
    pub fn module_checked(&self, name: &str, error: Option<&str>) -> Result<()> {
        let query = "update followed set checked_at = ?2, error = ?3 where name = ?1";
        lock(&self.connection).execute(query, params![name, now(), error])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(tag: &str, code: u8, size: u64) -> HostedModule {
        HostedModule {
            name: "web".into(),
            tag: tag.into(),
            code: Stored {
                sha256: format!("{code:064x}"),
                size,
            },
            artifacts: BTreeMap::new(),
        }
    }

    #[test]
    fn a_version_is_never_replaced() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Db::open(&dir.path().join("x.db"), true).unwrap();
        let by = By {
            who: "ci".into(),
            way: "access token".into(),
        };
        let publish = |new: &HostedModule| db.publish(&by, new, None, 100).unwrap();
        let no = |new: &HostedModule, status, text: &str| match publish(new) {
            Outcome::No(found, why) => assert!(found == status && why.contains(text), "{why}"),
            other => panic!("{other:?}"),
        };
        let one = version("v1.0.0", 1, 60);
        assert_eq!(publish(&one), Outcome::New);
        assert_eq!(publish(&one), Outcome::Same);
        no(&version("v1.0.0", 2, 60), 409, "never replaced");
        // The same file is there once, and counts once.
        assert_eq!(publish(&version("v1.0.1", 1, 60)), Outcome::New);
        assert_eq!(db.space_of_modules().unwrap(), 60);
        no(&version("v1.1.0", 3, 41), 507, "no space");
        assert_eq!(publish(&version("v1.1.0", 3, 40)), Outcome::New);

        // Removing it does not make room for another with its name.
        assert!(db.remove_module(&by, "web", "v1.0.0").unwrap());
        assert!(!db.remove_module(&by, "web", "v1.0.0").unwrap());
        no(&version("v1.0.0", 2, 1), 409, "was removed");
        assert_eq!(db.module_files().unwrap().len(), 2, "v1.0.1 needs it");
        assert!(
            db.module("web", "v1.0.0")
                .unwrap()
                .unwrap()
                .removed_at
                .is_some()
        );
        assert_eq!(publish(&one), Outcome::New);
        assert!(
            db.module("web", "v1.0.0")
                .unwrap()
                .unwrap()
                .removed_at
                .is_none()
        );
        let log: Vec<String> = db
            .audit(None, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert_eq!(log.iter().filter(|a| *a == "publish module").count(), 4);
        assert_eq!(log[1], "remove module");
    }
}
