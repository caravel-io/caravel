//! Access tokens.

use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::accounts::role;
use super::audit::{By, note};
use super::{Db, from_word, moment, now, seconds, word};
use crate::limits::lock;
use crate::rights::{Right, Rights};
use crate::settings::Oidc;

/// Of one account.
const MOST: i64 = 100;
/// The end of a token that has none: the last second that a date with four digits can say.
const NEVER: i64 = 253_402_300_799;

/// When the access tokens of people from the provider do not work, from the settings. Those of local accounts are not concerned.
#[derive(Default)]
pub struct TokenRules {
    /// The provider in the settings. Tokens of people from another one never work.
    pub issuer: Option<String>,
    /// After the provider refused them, until they sign in again.
    pub pause: bool,
    /// Unless they signed in within this time.
    pub within: Option<Duration>,
}

impl From<&Oidc> for TokenRules {
    fn from(oidc: &Oidc) -> Self {
        Self {
            issuer: Some(oidc.issuer.clone()),
            pause: oidc.pause_tokens,
            within: oidc.tokens_need_sign_in,
        }
    }
}

impl TokenRules {
    /// The condition in SQL for a token `t` that has not expired to work. **Whatever lets a token do something needs it.**
    pub fn sql(&self) -> String {
        let since = match (self.within, self.pause) {
            // `seen_at` is null after a refusal.
            (Some(time), _) => format!(" and a.seen_at > unixepoch() - {}", seconds(time)),
            (None, true) => " and a.seen_at is not null".into(),
            (None, false) => String::new(),
        };
        let here = self.is_from_here();
        format!(
            "exists (select 1 from admins a where a.number = t.admin and (a.issuer is null or ({here}{since})))"
        )
    }

    /// The condition for an account `a` from a provider to be from the one in the settings.
    fn is_from_here(&self) -> String {
        match &self.issuer {
            // In this form, nothing in it can be SQL.
            Some(issuer) => format!("a.issuer = cast(x'{}' as text)", hex::encode(issuer)),
            None => "false".into(),
        }
    }

    /// The condition for the owner `a` of a token to be from a provider that is not the one in the settings.
    fn is_from_elsewhere(&self) -> String {
        format!("a.issuer is not null and not ({})", self.is_from_here())
    }
}

/// An access token.
#[derive(Serialize, Debug)]
pub struct Token {
    /// The account that it belongs to.
    pub owner: String,
    pub name: String,
    pub rights: Rights,
    #[serde(with = "time::serde::rfc3339")]
    pub made_at: OffsetDateTime,
    /// The last second of the year 9999 if it has no end.
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
    /// Whether it does not work for now, until its owner signs in again.
    pub paused: bool,
    /// Whether that is because its owner is from a provider that is not the one in the settings. Then it also takes the old settings.
    pub other_provider: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub used_at: Option<OffsetDateTime>,
}

/// What a token may do. An action that this version does not know gives nothing.
fn rights(connection: &Connection, token: i64) -> rusqlite::Result<Rights> {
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

/// Whether a token that works until then works forever.
pub fn has_no_end(until: OffsetDateTime) -> bool {
    until.unix_timestamp() == NEVER
}

impl Db {
    /// Make an access token for an account. Returns until when it works, or why there is none.
    pub fn add_token(
        &self,
        by: &By,
        owner: &str,
        name: &str,
        hash: &str,
        rights: &Rights,
        time: Duration,
    ) -> Result<Result<OffsetDateTime, String>> {
        self.change(|t| {
            let query = "select number, role from admins where name = ?1";
            let found = t.query_row(query, [owner], |row| {
                Ok((row.get::<_, i64>(0)?, role(row, 1)?))
            });
            let Some((admin, role)) = found.optional()? else {
                return Ok(Err(format!("there is no account {owner}")));
            };
            if rights.0.is_empty() {
                return Ok(Err("it has to be allowed something".into()));
            }
            let theirs = role.rights();
            if !rights.0.iter().all(|r| theirs.may_some(r.action)) {
                let why = "a viewer can only have tokens that read facts";
                return Ok(Err(why.into()));
            }
            let has: i64 = t.query_row(
                "select count(*) from tokens where admin = ?1",
                [admin],
                |row| row.get(0),
            )?;
            if has >= MOST {
                return Ok(Err(format!("{owner} has {MOST} access tokens already")));
            }
            let now = now();
            let until = now.saturating_add(seconds(time)).min(NEVER);
            let added = t.execute(
                "insert into tokens (admin, name, hash, made_at, until) values (?1, ?2, ?3, ?4, ?5)
                 on conflict (admin, name) do nothing",
                params![admin, name, hash, now, until],
            )?;
            if added == 0 {
                return Ok(Err(format!("{owner} has a token {name} already")));
            }
            let token = t.last_insert_rowid();
            for Right { action, scope } in &rights.0 {
                t.execute(
                    "insert into rights (token, action, scope) values (?1, ?2, ?3)",
                    params![token, word(action)?, scope],
                )?;
            }
            let detail = match has_no_end(moment(until)) {
                true => format!("may {rights}, without an end"),
                false => format!("may {rights}, until {}", moment(until).date()),
            };
            note(t, by, "add token", &format!("{owner}/{name}"), &detail)?;
            Ok(Ok(moment(until)))
        })
    }

    pub fn remove_token(&self, by: &By, owner: &str, name: &str) -> Result<bool> {
        self.change(|t| {
            let removed = t.execute(
                "delete from tokens where name = ?2 and admin = (select number from admins where name = ?1)",
                [owner, name],
            )?;
            if removed == 1 {
                note(t, by, "remove token", &format!("{owner}/{name}"), "")?;
            }
            Ok(removed == 1)
        })
    }

    pub fn tokens(&self) -> Result<Vec<Token>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(&format!(
            "select t.number, a.name, t.name, t.made_at, t.until, t.used_at, not ({}), {}
                 from tokens t join admins a on a.number = t.admin order by a.name, t.name",
            self.rules.sql(),
            self.rules.is_from_elsewhere()
        ))?;
        let tokens = query.query_map([], |row| {
            Ok(Token {
                rights: rights(&connection, row.get(0)?)?,
                owner: row.get(1)?,
                name: row.get(2)?,
                made_at: moment(row.get(3)?),
                until: moment(row.get(4)?),
                used_at: row.get::<_, Option<i64>>(5)?.map(moment),
                paused: row.get(6)?,
                other_provider: row.get(7)?,
            })
        })?;
        Ok(tokens.collect::<rusqlite::Result<_>>()?)
    }

    /// Whose token has this hash, what it is called, and what it may do, if it still works.
    pub fn enter_with_token(&self, hash: &str) -> Result<Option<(String, String, Rights)>> {
        let now = now();
        self.change(|t| {
            let query = format!(
                "update tokens as t set used_at = ?2 where hash = ?1 and until > ?2 and {}
                 returning number, name, (select o.name from admins o where o.number = admin)",
                self.rules.sql()
            );
            let found = t.query_row(&query, params![hash, now], |row| {
                Ok((row.get::<_, i64>(0)?, row.get(1)?, row.get(2)?))
            });
            let Some((number, name, owner)) = found.optional()? else {
                return Ok(None);
            };
            Ok(Some((owner, name, rights(t, number)?)))
        })
    }
}
