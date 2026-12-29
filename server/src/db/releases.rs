//! The queries about versions of Caravel. The packages are in the same folder as the files of modules.

use anyhow::Result;
use caravel_protocol::module::Stored;
use caravel_protocol::signed::Version;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::{By, Db, Outcome, modules, moment, note, now};
use crate::limits::lock;

pub const TABLES: &str = "
-- Versions of Caravel for hosts, with the list of their files and its signature, as they came. Hosts check both again.
create table releases (
    version text primary key,
    sums text not null,
    signature text not null,
    added_at integer not null,
    added_by text not null
) strict;

create table release_files (
    version text not null references releases on delete cascade,
    name text not null,
    sha256 text not null,
    size integer not null,
    primary key (version, name)
) strict, without rowid;
";

/// The most versions. A small one takes little space, but each is some rows.
const MOST_RELEASES: i64 = 1000;

/// A package of Caravel.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct PackageFile {
    pub name: String,
    #[serde(flatten)]
    pub file: Stored,
}

/// A version of Caravel to add. Its signature was checked.
pub struct NewRelease<'a> {
    pub version: Version,
    pub sums: &'a str,
    pub signature: &'a str,
    pub packages: &'a [PackageFile],
}

/// A version of Caravel that the server has.
#[derive(Serialize, Clone, Debug)]
pub struct KeptRelease {
    pub version: String,
    #[serde(with = "time::serde::rfc3339")]
    pub added_at: OffsetDateTime,
    pub added_by: String,
    pub packages: Vec<PackageFile>,
}

impl Db {
    /// Whether a version could be added now, or packages to one that is there.
    pub fn may_add_release(&self, new: &NewRelease, most: u64) -> Result<Outcome> {
        self.change(|t| judge(t, new, most))
    }

    /// Add a version, or packages to one that is there. The files are in place.
    pub fn add_release(&self, by: &By, new: &NewRelease, most: u64) -> Result<Outcome> {
        self.change(|t| {
            let outcome = judge(t, new, most)?;
            if outcome != Outcome::New {
                return Ok(outcome);
            }
            let version = new.version.to_string();
            t.execute(
                "insert into releases (version, sums, signature, added_at, added_by) values (?1, ?2, ?3, ?4, ?5)
                 on conflict (version) do nothing",
                params![version, new.sums, new.signature, now(), by.who],
            )?;
            let mut names = vec![];
            for package in new.packages {
                t.execute(
                    "insert into release_files (version, name, sha256, size) values (?1, ?2, ?3, ?4)
                     on conflict (version, name) do nothing",
                    params![version, package.name, package.file.sha256, i64::try_from(package.file.size)?],
                )?;
                names.push(package.name.as_str());
            }
            note(t, by, "add release", &version, &names.join(", "))?;
            Ok(outcome)
        })
    }

    /// All versions, the newest first.
    pub fn releases(&self) -> Result<Vec<KeptRelease>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare("select version, added_at, added_by from releases")?;
        let mut files = connection.prepare(
            "select name, sha256, size from release_files where version = ?1 order by name",
        )?;
        let mut found = vec![];
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let version: String = row.get(0)?;
            let packages = files.query_map([&version], |row| {
                let size = row.get::<_, i64>(2)?.unsigned_abs();
                Ok(PackageFile {
                    name: row.get(0)?,
                    file: Stored {
                        sha256: row.get(1)?,
                        size,
                    },
                })
            })?;
            let packages = packages.collect::<rusqlite::Result<_>>()?;
            found.push(KeptRelease {
                version,
                added_at: moment(row.get(1)?),
                added_by: row.get(2)?,
                packages,
            });
        }
        // By their numbers: 0.10.0 comes after 0.9.0.
        found.sort_by_key(|release| std::cmp::Reverse(Version::parse(&release.version).ok()));
        Ok(found)
    }

    /// The list of a version and its signature.
    pub fn release_list(&self, version: Version) -> Result<Option<(String, String)>> {
        let query = "select sums, signature from releases where version = ?1";
        let found = lock(&self.connection).query_row(query, [version.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        });
        Ok(found.optional()?)
    }

    pub fn release_file(&self, version: Version, name: &str) -> Result<Option<Stored>> {
        let query = "select sha256, size from release_files where version = ?1 and name = ?2";
        let found =
            lock(&self.connection).query_row(query, params![version.to_string(), name], |row| {
                Ok(Stored {
                    sha256: row.get(0)?,
                    size: row.get::<_, i64>(1)?.unsigned_abs(),
                })
            });
        Ok(found.optional()?)
    }

    /// Whether it was there.
    pub fn remove_release(&self, by: &By, version: Version) -> Result<bool> {
        let version = version.to_string();
        self.change(|t| {
            let removed = t.execute("delete from releases where version = ?1", [&version])?;
            if removed == 1 {
                note(t, by, "remove release", &version, "")?;
            }
            Ok(removed == 1)
        })
    }
}

fn judge(t: &rusqlite::Transaction, new: &NewRelease, most: u64) -> Result<Outcome> {
    let version = new.version.to_string();
    let before = t.query_row(
        "select sums from releases where version = ?1",
        [&version],
        |row| row.get::<_, String>(0),
    );
    match before.optional()? {
        Some(sums) if sums != new.sums => {
            let why = format!(
                "the server has another {version}, with other files; remove that one first"
            );
            return Ok(Outcome::No(409, why));
        }
        Some(_) => {
            let mut query = t.prepare("select name from release_files where version = ?1")?;
            let there: Vec<String> = query
                .query_map([&version], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if new
                .packages
                .iter()
                .all(|package| there.contains(&package.name))
            {
                return Ok(Outcome::Same);
            }
        }
        None => {
            let count: i64 = t.query_row("select count(*) from releases", [], |row| row.get(0))?;
            if count >= MOST_RELEASES {
                let why = format!(
                    "the server has {MOST_RELEASES} versions of Caravel, which is the limit"
                );
                return Ok(Outcome::No(507, why));
            }
        }
    }
    let files = new.packages.iter().map(|package| &package.file);
    if !modules::fits(t, files, most)? {
        return Ok(Outcome::No(507, modules::FULL.into()));
    }
    Ok(Outcome::New)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_added_completed_and_removed() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Db::open(&dir.path().join("x.db"), true).unwrap();
        let by = By {
            who: "ann".into(),
            way: "command line".into(),
        };
        let package = |name: &str, hash: u8, size| PackageFile {
            name: name.into(),
            file: Stored {
                sha256: format!("{hash:064x}"),
                size,
            },
        };
        let add = |version: &str, sums: &str, packages: &[PackageFile]| {
            let version = Version::parse(version).unwrap();
            db.add_release(
                &by,
                &NewRelease {
                    version,
                    sums,
                    signature: "s",
                    packages,
                },
                100,
            )
            .unwrap()
        };
        let (deb, rpm) = (package("a.deb", 1, 40), package("a.rpm", 2, 40));
        assert_eq!(add("0.9.0", "x", std::slice::from_ref(&deb)), Outcome::New);
        assert_eq!(add("0.9.0", "x", std::slice::from_ref(&deb)), Outcome::Same);
        // The rest of it, later.
        assert_eq!(add("0.9.0", "x", &[deb.clone(), rpm]), Outcome::New);
        assert!(matches!(add("0.9.0", "y", &[deb]), Outcome::No(409, _)));
        // They share the space with modules.
        assert!(matches!(
            add("0.10.0", "z", &[package("b.deb", 3, 21)]),
            Outcome::No(507, _)
        ));
        assert_eq!(add("0.10.0", "z", &[package("b.deb", 3, 20)]), Outcome::New);
        assert_eq!(
            (
                db.space_of_modules().unwrap(),
                db.module_files().unwrap().len()
            ),
            (100, 3)
        );

        let versions = || {
            db.releases()
                .unwrap()
                .into_iter()
                .map(|r| r.version)
                .collect::<Vec<_>>()
        };
        assert_eq!(versions(), ["0.10.0", "0.9.0"]);
        let version = Version::parse("0.9.0").unwrap();
        assert_eq!(
            db.release_list(version).unwrap().unwrap(),
            ("x".into(), "s".into())
        );
        assert_eq!(db.release_file(version, "a.rpm").unwrap().unwrap().size, 40);
        assert!(db.release_file(version, "b.deb").unwrap().is_none());
        assert!(
            db.remove_release(&by, version).unwrap() && !db.remove_release(&by, version).unwrap()
        );
        assert_eq!((versions().len(), db.module_files().unwrap().len()), (1, 1));
        let log = db.audit(None, 10).unwrap();
        assert_eq!(
            log.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(),
            [
                "remove release",
                "add release",
                "add release",
                "add release"
            ]
        );
    }
}
