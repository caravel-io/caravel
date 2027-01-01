//! What the web GUI shows of commands on hosts. Each query reads a part, however much there is, as pages load again and again.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use caravel_protocol::commands::{Id, Listed, OnHost, Sent, State, Stream};
use rusqlite::{OptionalExtension as _, Row, Transaction, params};

use super::commands::{SENT, sent};
use super::{Db, from_word, word};
use crate::upgrade_hosts::Upgrade;

/// The most pieces of one stream to put together. A host can send one byte in each.
const MOST_PIECES: i64 = 500;

/// A command, and how many hosts there are in each state.
pub struct Overview {
    /// For the other queries here.
    pub number: i64,
    pub listed: Listed,
}

/// How a command stands on one host.
pub struct OneHost {
    pub on: OnHost,
    /// The ID of the host, unless it was removed.
    pub id: Option<String>,
    /// How much of each stream the server got. It deletes it after a while.
    pub stdout_here: u64,
    pub stderr_here: u64,
}

/// A command that a host was to run.
pub struct Earlier {
    pub sent: Sent,
    pub on: OneHost,
}

/// The columns for [`one_host`].
pub(super) const ON_HOST: &str =
    "h.name, h.state, h.code, h.error, h.duration_ms, h.stdout, h.stderr,
    h.stdout_here, h.stderr_here, (select id from hosts where number = h.host)";

pub(super) fn one_host(row: &Row, at: usize) -> rusqlite::Result<OneHost> {
    let size =
        |n: usize| -> rusqlite::Result<u64> { Ok(row.get::<_, i64>(at + n)?.unsigned_abs()) };
    let (stdout_here, stderr_here) = (size(7)?, size(8)?);
    let on = OnHost {
        name: row.get(at)?,
        state: from_word(row.get(at + 1)?)?,
        online: None,
        code: row.get(at + 2)?,
        error: row.get(at + 3)?,
        duration_ms: row.get::<_, Option<i64>>(at + 4)?.map(i64::unsigned_abs),
        stdout_bytes: size(5)?.max(stdout_here),
        stderr_bytes: size(6)?.max(stderr_here),
    };
    Ok(OneHost {
        on,
        id: row.get(at + 9)?,
        stdout_here,
        stderr_here,
    })
}

/// On how many hosts a command is in each state.
pub(super) fn states(t: &Transaction, command: i64) -> Result<BTreeMap<String, u64>> {
    let query = "select state, count(*) from command_hosts where command = ?1 group by state";
    let mut query = t.prepare_cached(query)?;
    let states = query.query_map([command], |row| {
        Ok((row.get(0)?, row.get::<_, i64>(1)?.unsigned_abs()))
    })?;
    Ok(states.collect::<rusqlite::Result<_>>()?)
}

fn overview(row: &Row) -> rusqlite::Result<Overview> {
    let (sent, hosts) = (sent(row)?, BTreeMap::new());
    Ok(Overview {
        number: row.get(7)?,
        listed: Listed { sent, hosts },
    })
}

impl Db {
    /// The commands before this number, the newest first.
    pub fn commands_before(&self, before: Option<i64>, most: u32) -> Result<Vec<Overview>> {
        self.look(|t| {
            let query = format!(
                "select {SENT}, c.number from commands c where ?1 is null or c.number < ?1
                 order by c.number desc limit ?2"
            );
            let mut query = t.prepare_cached(&query)?;
            let found = query.query_map(params![before, most], overview)?;
            let mut found = found.collect::<rusqlite::Result<Vec<_>>>()?;
            for one in &mut found {
                one.listed.hosts = states(t, one.number)?;
            }
            Ok(found)
        })
    }

    /// One command, by its whole ID.
    pub fn overview(&self, id: &Id) -> Result<Option<Overview>> {
        self.look(|t| {
            let query = format!("select {SENT}, c.number from commands c where c.id = ?1");
            let mut query = t.prepare_cached(&query)?;
            let Some(mut one) = query.query_row([id.as_str()], overview).optional()? else {
                return Ok(None);
            };
            one.listed.hosts = states(t, one.number)?;
            Ok(Some(one))
        })
    }

    /// Some of the hosts of a command, by name, of those in this state.
    pub fn hosts_of_command(
        &self,
        command: i64,
        state: Option<State>,
        skip: usize,
        most: usize,
    ) -> Result<Vec<OneHost>> {
        self.look(|t| {
            let state = state.map(|state| word(&state)).transpose()?;
            let query = format!(
                "select {ON_HOST} from command_hosts h where h.command = ?1 and (?2 is null or h.state = ?2)
                 order by h.name limit ?3 offset ?4"
            );
            let mut query = t.prepare_cached(&query)?;
            let (most, skip) = (i64::try_from(most)?, i64::try_from(skip)?);
            let hosts = query.query_map(params![command, state, most, skip], |row| one_host(row, 0))?;
            Ok(hosts.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn host_of_command(&self, command: i64, name: &str) -> Result<Option<OneHost>> {
        self.look(|t| {
            let query = format!(
                "select {ON_HOST} from command_hosts h where h.command = ?1 and h.name = ?2"
            );
            let mut query = t.prepare_cached(&query)?;
            Ok(query
                .query_row(params![command, name], |row| one_host(row, 0))
                .optional()?)
        })
    }

    /// The end of what a host printed, at most this much.
    pub fn end_of_output(
        &self,
        command: i64,
        host: &str,
        stream: Stream,
        most: usize,
    ) -> Result<Vec<u8>> {
        self.look(|t| {
            let mut query = t.prepare_cached(
                "select data from command_output where command = ?1 and name = ?2 and stream = ?3
                 order by number desc limit ?4",
            )?;
            let mut rows = query.query(params![command, host, word(&stream)?, MOST_PIECES])?;
            let (mut pieces, mut size): (Vec<Vec<u8>>, usize) = (vec![], 0);
            while size < most
                && let Some(row) = rows.next()?
            {
                let piece: Vec<u8> = row.get(0)?;
                size += piece.len();
                pieces.push(piece);
            }
            pieces.reverse();
            let mut end = pieces.concat();
            end.drain(..end.len().saturating_sub(most));
            Ok(end)
        })
    }

    /// A part of what a host printed, from this byte on.
    pub fn part_of_output(
        &self,
        command: i64,
        host: &str,
        stream: Stream,
        from: usize,
        most: usize,
    ) -> Result<Vec<u8>> {
        self.look(|t| {
            // Its size is known without reading a piece.
            let mut query = t.prepare_cached(
                "select number, length(data) from command_output
                 where command = ?1 and name = ?2 and stream = ?3 order by number",
            )?;
            let mut read = t.prepare_cached("select data from command_output where number = ?1")?;
            let mut rows = query.query(params![command, host, word(&stream)?])?;
            let (mut at, mut part) = (0, vec![]);
            while part.len() < most
                && let Some(row) = rows.next()?
            {
                let size = usize::try_from(row.get::<_, i64>(1)?)?;
                if at + size > from {
                    let piece: Vec<u8> =
                        read.query_row([row.get::<_, i64>(0)?], |row| row.get(0))?;
                    part.extend(piece.iter().skip(from.saturating_sub(at)));
                }
                at += size;
            }
            part.truncate(most);
            Ok(part)
        })
    }

    /// The last time that each host was sent this text, by the number of the host.
    pub fn upgrades(&self, text: &str) -> Result<HashMap<i64, Upgrade>> {
        self.look(|t| {
            let mut query = t.prepare_cached(
                // The last command of each host is looked for once, and not again for each of its commands. The first join begins
                // with the commands, as few have this text.
                "with last as (
                    select h.host as host, max(h.command) as command
                    from commands c cross join command_hosts h on h.command = c.number
                    where c.text = ?1 and h.host is not null group by h.host)
                 select l.host, c.id, h.state,
                    coalesce((select r.received_at from runs r where r.host = l.host order by r.number desc limit 1) >= c.made_at, 0)
                 from last l join command_hosts h on h.host = l.host and h.command = l.command
                 join commands c on c.number = l.command",
            )?;
            let found = query.query_map([text], |row| {
                let upgrade = Upgrade {
                    id: from_word(row.get(1)?)?,
                    state: from_word(row.get(2)?)?,
                    reported: row.get(3)?,
                };
                Ok((row.get(0)?, upgrade))
            })?;
            Ok(found.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The hosts that sent a list of their packages without this one, by number.
    pub fn without_package(&self, name: &str) -> Result<HashSet<i64>> {
        self.look(|t| {
            let mut query = t.prepare_cached(
                "select number from hosts h where packages is not null
                 and not exists (select 1 from packages p where p.host = h.number and p.name = ?1)",
            )?;
            let found = query.query_map([name], |row| row.get(0))?;
            Ok(found.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// The last commands for a host, the newest first.
    pub fn commands_on(&self, host: i64, most: u32) -> Result<Vec<Earlier>> {
        self.look(|t| {
            let query = format!(
                "select {SENT}, {ON_HOST} from command_hosts h join commands c on c.number = h.command
                 where h.host = ?1 order by h.command desc limit ?2"
            );
            let mut query = t.prepare_cached(&query)?;
            let found = query.query_map([host, i64::from(most)], |row| {
                Ok(Earlier { sent: sent(row)?, on: one_host(row, 7)? })
            })?;
            Ok(found.collect::<rusqlite::Result<_>>()?)
        })
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::*;
    use crate::limits::lock;

    fn fill(sql: &str) -> (tempfile::TempDir, Db) {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Db::open(&dir.path().join("x.db"), true).unwrap();
        let fill = |connection: &Connection| connection.execute_batch(sql).unwrap();
        fill(&lock(&db.connection));
        (dir, db)
    }

    const ID: &str = "0123456789abcdef0123456789abcdef";

    /// Every page with hosts asks for this, and commands are kept for good. It was 6 s here.
    #[test]
    fn many_commands_do_not_make_the_list_of_hosts_slow() {
        let (_dir, db) = fill(
            "with recursive n(i) as (select 1 union all select i + 1 from n where i < 200)
             insert into hosts (id, name, state, key, address, asked_at, joined_at, seen_at)
                select 'id' || i, 'h' || i, 'joined', 'k' || i, '', 1, 1, 1 from n;
             with recursive n(i) as (select 1 union all select i + 1 from n where i < 300)
             insert into commands (id, text, sensitive, who, made_at, until, timeout)
                select printf('%032x', i), iif(i in (7, 9), 'upgrade', 'uptime'), 0, 'blackbeard', i, 2, 3 from n;
             insert into command_hosts (command, name, host, state)
                select c.number, h.name, h.number, iif(c.number = 9 and h.number = 1, 'failed', 'ok') from commands c, hosts h
                where c.number != 9 or h.number < 3;
             insert into runs (host, run_id, received_at, finished_at, duration_ms, mode, status, manifest, summary, size)
                values (1, 'a', 8, 8, 1, 'apply', 'ok', 'x', '{}', 1), (2, 'b', 9, 9, 1, 'apply', 'ok', 'x', '{}', 1);",
        );
        let begun = std::time::Instant::now();
        let found = db.upgrades("upgrade").unwrap();
        let took = begun.elapsed();
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
        let of = |host| {
            let one: &Upgrade = &found[&host];
            (one.id.as_str().to_string(), one.state, one.reported)
        };
        assert_eq!(found.len(), 200);
        assert_eq!(of(1), (format!("{:032x}", 9), State::Failed, false));
        assert_eq!(of(2), (format!("{:032x}", 9), State::Ok, true));
        assert_eq!(of(3), (format!("{:032x}", 7), State::Ok, false));
    }

    #[test]
    fn output_comes_in_parts() {
        let (_dir, db) = fill(&format!(
            "insert into commands (id, text, sensitive, who, made_at, until, timeout) values ('{ID}', 'x', 0, 'blackbeard', 1, 2, 3);
             insert into command_hosts (command, name, state) values (1, 'a', 'ok'), (1, 'b', 'ok'), (1, 'c', 'failed');
             insert into command_output (command, name, stream, data) values
                (1, 'a', 'stdout', cast('one ' as blob)), (1, 'b', 'stdout', cast('other' as blob)),
                (1, 'a', 'stderr', cast('error' as blob)), (1, 'a', 'stdout', cast('two ' as blob)),
                (1, 'a', 'stdout', cast('three' as blob));"
        ));
        let (out, err) = (Stream::Stdout, Stream::Stderr);
        let end = |host, stream, most| {
            String::from_utf8(db.end_of_output(1, host, stream, most).unwrap()).unwrap()
        };
        assert_eq!(end("a", out, 100), "one two three");
        assert_eq!(end("a", out, 7), "o three");
        assert_eq!(
            (end("a", err, 5), end("b", err, 5)),
            ("error".into(), "".into())
        );
        let part = |from, most| {
            String::from_utf8(db.part_of_output(1, "a", out, from, most).unwrap()).unwrap()
        };
        assert_eq!(part(0, 100), "one two three");
        assert_eq!((part(2, 4), part(4, 4)), ("e tw".into(), "two ".into()));
        assert_eq!(
            (part(12, 9), part(13, 9), part(99, 9)),
            ("e".into(), "".into(), "".into())
        );

        let id = Id::parse(ID).unwrap();
        let one = db.overview(&id).unwrap().unwrap();
        assert_eq!((one.listed.hosts["ok"], one.listed.hosts["failed"]), (2, 1));
        assert!(db.overview(&Id::random().unwrap()).unwrap().is_none());
        let names = |state, skip, most| -> Vec<String> {
            let hosts = db.hosts_of_command(1, state, skip, most).unwrap();
            hosts.into_iter().map(|h| h.on.name).collect()
        };
        assert_eq!(names(None, 0, 2), ["a", "b"]);
        assert_eq!(names(None, 2, 2), ["c"]);
        assert_eq!(names(Some(State::Failed), 0, 2), ["c"]);
        assert!(db.host_of_command(1, "d").unwrap().is_none());
    }

    #[test]
    fn tiny_pieces_do_not_take_for_ever() {
        let (_dir, db) = fill(&format!(
            "insert into commands (id, text, sensitive, who, made_at, until, timeout) values ('{ID}', 'x', 0, 'blackbeard', 1, 2, 3);
             insert into command_output (command, name, stream, data)
                with recursive n(x) as (select 1 union all select x + 1 from n where x < 20000)
                select 1, 'a', 'stdout', cast('y' as blob) from n;"
        ));
        let end = db.end_of_output(1, "a", Stream::Stdout, 10_000).unwrap();
        assert_eq!(end.len(), usize::try_from(MOST_PIECES).unwrap());
        let part = db
            .part_of_output(1, "a", Stream::Stdout, 19_000, 2000)
            .unwrap();
        assert_eq!(part.len(), 1000);
    }
}
