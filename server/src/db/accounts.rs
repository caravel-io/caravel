//! Who may use the web GUI, and their sessions.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::Result;
use caravel_protocol::output::plain;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::audit::{By, note, note_some};
use super::commands;
use super::{Db, moment, now, seconds, word};
use crate::accounts::Person;
use crate::limits::lock;
use crate::rights::Role;
use crate::settings::Limits;

/// How long the link to set a password works.
const LINK: i64 = 86400;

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

/// A session that has not ended.
pub struct OpenSession {
    /// Its hash.
    pub token: String,
    pub began_at: OffsetDateTime,
    pub seen_at: OffsetDateTime,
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
    /// When they last signed in. None if they never did, or if the provider refused them after that.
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

pub(super) fn role(row: &Row, at: usize) -> rusqlite::Result<Role> {
    Ok(match row.get::<_, String>(at)?.as_str() {
        "admin" => Role::Admin,
        _ => Role::Viewer,
    })
}

/// Before the session goes. One that is gone already has no entry.
fn note_sign_out(t: &Transaction, token: &str, way: &str, why: &str) -> Result<()> {
    let query =
        "select a.name from sessions s join admins a on a.number = s.admin where s.token = ?1";
    let who: Option<String> = t.query_row(query, [token], |row| row.get(0)).optional()?;
    let Some(who) = who else { return Ok(()) };
    let by = By {
        who,
        way: way.into(),
    };
    note_some(t, &by, "sign out", "", &plain(why, 300))
}

impl Db {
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
                // The trigger only does this if there was a password, which the first account may never have had.
                t.execute(
                    "delete from tokens where admin in (select number from admins where name = ?1)",
                    [name],
                )?;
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
            // In another browser, the provider may have refused them.
            t.execute(
                "update admins set seen_at = ?2 where name = ?1 and seen_at is null",
                params![by.who, now()],
            )?;
            let detail = format!("role {}, {subject} at {issuer}", word(&role)?);
            change_role(t, &by, old, role, &detail)
        })
    }

    /// The provider said no when it was asked again whose session this is. It ends, and so does what they had hosts do.
    pub fn refused(&self, token: &str, why: &str) -> Result<()> {
        self.change(|t| {
            note_sign_out(t, token, "provider", why)?;
            commands::end_those_of_session(t, token)?;
            t.execute(
                "update admins set seen_at = null where number in (select admin from sessions where token = ?1)",
                [token],
            )?;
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

    /// The sessions of someone that have not ended, newest first.
    pub fn sessions_of(&self, name: &str, limits: Limits) -> Result<Vec<OpenSession>> {
        let now = now();
        let connection = lock(&self.connection);
        let mut query = connection.prepare_cached(
            "select s.token, s.began_at, s.seen_at from sessions s join admins a on a.number = s.admin
             where a.name = ?1 and s.seen_at > ?2 and s.began_at > ?3 order by s.began_at desc",
        )?;
        let ends = params![
            name,
            now - seconds(limits.idle),
            now - seconds(limits.session)
        ];
        let all = query.query_map(ends, |row| {
            Ok(OpenSession {
                token: row.get(0)?,
                began_at: moment(row.get(1)?),
                seen_at: moment(row.get(2)?),
            })
        })?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    /// End all sessions of someone but this one.
    pub fn sign_out_others(&self, by: &By, token: &str) -> Result<()> {
        self.change(|t| {
            let ended = t.execute(
                "delete from sessions where token != ?2 and admin in (select number from admins where name = ?1)",
                [&by.who, token],
            )?;
            if ended > 0 {
                note_some(t, by, "sign out", "", &format!("{ended} other sessions"))?;
            }
            Ok(())
        })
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

    /// End a session, and say why.
    pub fn sign_out(&self, token: &str, way: &str, why: &str) -> Result<()> {
        self.change(|t| {
            note_sign_out(t, token, way, why)?;
            t.execute("delete from sessions where token = ?1", [token])?;
            Ok(())
        })
    }
}
