//! The audit log: what admins did, and what else happened.

use anyhow::Result;
use rusqlite::{Transaction, params};
use serde::Serialize;
use time::OffsetDateTime;

use super::commands::RUN;
use super::{Db, moment, now};
use crate::limits::lock;
use crate::upgrade_hosts::COMMAND;

/// Who does something that belongs in the audit log.
#[derive(Clone, Debug)]
pub struct By {
    pub who: String,
    /// `command line`, or `web` or `access token` and the address, or how else it came.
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

/// What an entry is about, for the filters of the web GUI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Commands,
    Updates,
    Enrollment,
    Accounts,
    Modules,
    Server,
}

/// Every action that is ever noted. `note` checks that in all tests.
const ACTIONS: &[(&str, Kind)] = &[
    (RUN, Kind::Commands),
    ("cancel command", Kind::Commands),
    ("add release", Kind::Updates),
    ("remove release", Kind::Updates),
    (UPGRADE_SERVER, Kind::Updates),
    ("change version", Kind::Updates),
    ("approve host", Kind::Enrollment),
    ("refuse host", Kind::Enrollment),
    ("remove host", Kind::Enrollment),
    ("join", Kind::Enrollment),
    (ASK_TO_JOIN, Kind::Enrollment),
    (WRONG_PSK, Kind::Enrollment),
    ("renew certificate", Kind::Enrollment),
    (SHARED_IDENTITY, Kind::Enrollment),
    ("show psk", Kind::Server),
    ("rotate psk", Kind::Server),
    ("sign in", Kind::Accounts),
    ("sign out", Kind::Accounts),
    (FAILED_SIGN_IN, Kind::Accounts),
    (WRONG_TOKEN, Kind::Accounts),
    (READ_FACTS, Kind::Accounts),
    ("get account", Kind::Accounts),
    ("lose account", Kind::Accounts),
    ("add admin", Kind::Accounts),
    ("remove admin", Kind::Accounts),
    ("reset admin", Kind::Accounts),
    ("change role", Kind::Accounts),
    ("set password", Kind::Accounts),
    ("add token", Kind::Accounts),
    ("remove token", Kind::Accounts),
    ("add module", Kind::Modules),
    ("publish module", Kind::Modules),
    ("remove module", Kind::Modules),
    ("follow module", Kind::Modules),
    ("unfollow module", Kind::Modules),
    ("make backup", Kind::Server),
    (START, Kind::Server),
];

pub const UPGRADE_SERVER: &str = "asked to upgrade the server from";
pub const ASK_TO_JOIN: &str = "ask to join";
pub const WRONG_PSK: &str = "use wrong psk";
pub const SHARED_IDENTITY: &str = "share identity";
pub const FAILED_SIGN_IN: &str = "fail to sign in";
pub const WRONG_TOKEN: &str = "use wrong token";
pub const READ_FACTS: &str = "read facts";
pub const START: &str = "start server";

/// What people do without being let in. All of them together have one limit, as they can come from any address and under any name.
const OF_STRANGERS: [&str; 3] = [ASK_TO_JOIN, WRONG_PSK, WRONG_TOKEN];
/// Entries a day of one action, for each `who`, of what can happen again and again without an admin.
const MOST_A_DAY: i64 = 100;
/// How far back to count.
const LOOK_BACK: i64 = 20_000;

/// Without the text of a command, as only the page of the command shows that, and decides to whom.
const DETAIL: &str = "case when action = 'run command' and instr(detail, ':') > 0
    then substr(detail, 1, instr(detail, ':') - 1) else detail end";

impl Kind {
    pub const ALL: [Self; 6] = [
        Self::Commands,
        Self::Updates,
        Self::Enrollment,
        Self::Accounts,
        Self::Modules,
        Self::Server,
    ];

    /// Also in the address of the page.
    pub fn word(self) -> &'static str {
        match self {
            Self::Commands => "commands",
            Self::Updates => "updates",
            Self::Enrollment => "enrollment",
            Self::Accounts => "accounts",
            Self::Modules => "modules",
            Self::Server => "server",
        }
    }

    /// The condition for it. Upgrades of hosts are commands too, and are in both.
    fn sql(self) -> String {
        let actions: Vec<String> = (ACTIONS.iter())
            .filter(|(_, kind)| *kind == self)
            .map(|(action, _)| format!("'{action}'"))
            .collect();
        let these = format!("action in ({})", actions.join(", "));
        match self {
            Self::Updates => format!(
                "({these} or (action = '{RUN}' and
                  substr(detail, instr(detail, ':') + 2) || ' ' like '{COMMAND} %'))"
            ),
            _ => these,
        }
    }
}

/// Write to the audit log, in the transaction of what is done: one cannot be without the other.
pub(super) fn note(
    t: &Transaction,
    by: &By,
    action: &str,
    target: &str,
    detail: &str,
) -> Result<()> {
    debug_assert!(
        ACTIONS.iter().any(|(a, _)| *a == action),
        "{action} has no kind"
    );
    t.prepare_cached(
        "insert into audit (at, who, way, action, target, detail) values (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![now(), by.who, by.way, action, target, detail])?;
    Ok(())
}

/// The same for what happens without an admin. The log is never shortened, so nobody may fill the disk with it: what is over the limit
/// is not in it, and the last entry says so. The journal has all of it.
pub(super) fn note_some(
    t: &Transaction,
    by: &By,
    action: &str,
    target: &str,
    detail: &str,
) -> Result<()> {
    // Somebody from the provider can have no account here, and may choose their name there.
    let is_unknown = action == FAILED_SIGN_IN
        && !t
            .prepare_cached("select exists (select 1 from admins where name = ?1)")?
            .query_row([&by.who], |row| row.get(0))?;
    let fits = match (OF_STRANGERS.contains(&action), is_unknown) {
        (true, _) => "?3 = ?3",
        (false, true) => "who not in (select name from admins)",
        (false, false) => "who = ?3",
    };
    let before: i64 = t
        .prepare_cached(&format!(
            "select count(*) from (select at, who, action from audit order by number desc limit ?4)
             where at > ?1 and action = ?2 and {fits}",
        ))?
        .query_row(params![now() - 86400, action, by.who, LOOK_BACK], |row| {
            row.get(0)
        })?;
    match before + 1 {
        n if n < MOST_A_DAY => note(t, by, action, target, detail),
        MOST_A_DAY => {
            let more = "(more of this today is only in the journal)";
            note(
                t,
                by,
                action,
                target,
                format!("{detail} {more}").trim_start(),
            )
        }
        _ => Ok(()),
    }
}

impl Db {
    /// Something happened that changes nothing in the database. It has a limit; see `note_some`.
    pub fn happened(&self, by: &By, action: &str, target: &str, detail: &str) -> Result<()> {
        self.change(|t| note_some(t, by, action, target, detail))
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

    /// The audit log, newest first: at most so many entries, and only those before a number.
    pub fn audit(&self, before: Option<i64>, most: u32) -> Result<Vec<Entry>> {
        self.entries("detail", "true", &[], before, most)
    }

    /// The same for the web GUI: of one kind, and with every word of `q` somewhere. Without the text of commands, which is not searched either.
    pub fn logbook(
        &self,
        kind: Option<Kind>,
        q: &str,
        before: Option<i64>,
        most: u32,
    ) -> Result<Vec<Entry>> {
        let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
        let mut which = kind.map_or("true".into(), Kind::sql);
        for number in 0..words.len() {
            which += &format!(
                " and instr(lower(who || ' ' || way || ' ' || action || ' ' || target || ' ' || {DETAIL}), ?{}) > 0",
                number + 3
            );
        }
        self.entries(DETAIL, &which, &words, before, most)
    }

    /// `detail` and `which` are SQL, and never have a value in them. `words` are `?3` and on in it.
    fn entries(
        &self,
        detail: &str,
        which: &str,
        words: &[String],
        before: Option<i64>,
        most: u32,
    ) -> Result<Vec<Entry>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare(&format!(
            "select number, at, who, way, action, target, {detail} from audit
             where number < ?1 and {which} order by number desc limit ?2"
        ))?;
        let before = before.unwrap_or(i64::MAX);
        let mut values: Vec<&dyn rusqlite::ToSql> = vec![&before, &most];
        values.extend(words.iter().map(|word| word as &dyn rusqlite::ToSql));
        let entries = query.query_map(values.as_slice(), |row| {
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
