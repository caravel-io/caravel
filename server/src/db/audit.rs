//! The audit log: what admins did.

use anyhow::Result;
use rusqlite::{Transaction, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::{Db, moment, now};
use crate::limits::lock;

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
pub(super) fn note(
    t: &Transaction,
    by: &By,
    action: &str,
    target: &str,
    detail: &str,
) -> Result<()> {
    t.prepare_cached(
        "insert into audit (at, who, way, action, target, detail) values (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![now(), by.who, by.way, action, target, detail])?;
    Ok(())
}

impl Db {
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
}
