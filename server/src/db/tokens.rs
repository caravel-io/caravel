//! Access tokens.

use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::audit::{By, note};
use super::{Db, from_word, moment, now, seconds, word};
use crate::limits::lock;
use crate::rights::{Right, Rights};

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

impl Db {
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
}
