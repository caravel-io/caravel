//! The queries about commands on hosts. `docs/dev/SERVER_SECURITY.md` has the rules, and [`Db::let_out`] is the only place that lets
//! a command go to a host.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::commands::{
    Done, Id, Listed, MOST_KEPT, OnHost, Order, Printed, Progress, Sent, State, Stream, ToHost,
};
use caravel_protocol::output::plain;
use rusqlite::{Connection, OptionalExtension as _, Row, Transaction, TransactionBehavior, params};

use super::{By, Db, from_word, moment, note, now, word};
use crate::limits::lock;

pub const TABLES: &str = "
-- Commands to run on hosts. Like the audit log, they are kept for good, but not their output.
create table commands (
    number integer primary key,
    -- 128 random bits, so that no ID is ever used twice.
    id text not null unique,
    -- Deleted once all hosts are done, if it is sensitive.
    text text,
    sensitive integer not null,
    who text not null,
    -- The hash of the access token that it came with. Not its name, which another one can get later.
    token text,
    made_at integer not null,
    -- When it is too late to send it.
    until integer not null,
    -- Seconds that it may run.
    timeout integer not null,
    -- Bytes of output that are here.
    stored integer not null default 0
) strict;
create index commands_with_token on commands (token) where token is not null;
create index commands_with_output on commands (number, stored) where stored > 0;
create index commands_with_a_secret on commands (number) where sensitive and text is not null;

create table command_hosts (
    command integer not null references commands on delete cascade,
    -- What the host was called then.
    name text not null,
    -- Null once it is removed.
    host integer references hosts on delete set null,
    -- The words of `State`.
    state text not null,
    sent_at integer,
    -- Whether the host itself said how it ended. Only the first time counts.
    answered integer not null default 0,
    -- 1 if it is to be stopped, and 2 once the host was told.
    cancel integer not null default 0,
    code integer,
    error text,
    duration_ms integer,
    -- How much it printed, and how much of that is here.
    stdout integer not null default 0,
    stderr integer not null default 0,
    stdout_here integer not null default 0,
    stderr_here integer not null default 0,
    primary key (command, name)
) strict, without rowid;
create index commands_going_on on command_hosts (state) where state in ('waiting', 'running');
create index commands_of_a_host on command_hosts (host) where answered = 0 and sent_at is not null;

create table command_output (
    -- Never used twice, as whoever watches asks for what comes after one.
    number integer primary key autoincrement,
    command integer not null references commands on delete cascade,
    name text not null,
    stream text not null,
    data blob not null
) strict;
create index output_of_a_command on command_output (command, number);

-- However a host goes, nothing that waits for it is left.
create trigger a_host_goes before delete on hosts begin
    update command_hosts set state = 'canceled', error = 'the host was removed'
        where host = old.number and state = 'waiting';
    update command_hosts set state = 'unknown', error = 'the host was removed while the command ran'
        where host = old.number and state = 'running';
end;
create trigger a_token_goes before delete on tokens begin
    update command_hosts set state = 'canceled', error = 'the access token was removed'
        where state = 'waiting' and command in (select number from commands where token = old.hash);
    update command_hosts set cancel = 1
        where state = 'running' and cancel = 0
        and command in (select number from commands where token = old.hash);
end;
";

/// Commands that wait or run, in all and for each access token.
const MOST_AT_ONCE: i64 = 100;
const MOST_WITH_TOKEN: i64 = 10;
/// Output of one command. After that, only the beginning of what each further host prints is kept.
const MOST_OF_ONE: u64 = 100 * 1024 * 1024;
const BEGINNING: u64 = 4096;
/// Output of all commands, and what is left after the oldest was deleted.
const MOST_OUTPUT: i64 = 1_000_000_000;
const LESS_OUTPUT: i64 = 900_000_000;
/// How long output is kept.
const KEEP: i64 = 90 * 86400;
/// How much longer than its timeout to wait for the result of a command. It is still taken after that.
const LATE: i64 = 120;
/// The most pieces of output in one answer, of 32 KB each.
const PIECES: usize = 128;

/// A command to run on hosts that are named in full.
pub struct New<'a> {
    pub text: &'a str,
    pub sensitive: bool,
    /// Seconds.
    pub wait: u64,
    pub timeout: u64,
    pub hosts: &'a [String],
    /// The hash of the access token, if it comes with one.
    pub token: Option<&'a str>,
}

/// How a command stands, with the IDs of its hosts in the same order.
pub struct Standing {
    pub progress: Progress,
    pub ids: Vec<Option<String>>,
}

/// The columns for [`sent`].
const SENT: &str = "c.id, c.text, c.sensitive, c.who, c.made_at, c.until, c.timeout";

fn sent(row: &Row) -> rusqlite::Result<Sent> {
    let sensitive = row.get(2)?;
    Ok(Sent {
        id: from_word(row.get(0)?)?,
        command: row.get::<_, Option<String>>(1)?.filter(|_| !sensitive),
        sensitive,
        by: row.get(3)?,
        made_at: moment(row.get(4)?),
        until: moment(row.get(5)?),
        timeout_seconds: row.get::<_, i64>(6)?.unsigned_abs(),
    })
}

/// Delete the text of sensitive commands that no host needs any more.
fn forget_secrets(t: &Transaction) -> Result<()> {
    t.prepare_cached(
        "update commands set text = null where sensitive and text is not null and not exists (
            select 1 from command_hosts h
            where h.command = commands.number and h.state in ('waiting', 'running'))",
    )?
    .execute([])?;
    Ok(())
}

/// A row of `command_hosts` that a host may still say something about, which it was sent and has not answered.
struct Open {
    command: i64,
    name: String,
    stdout: u64,
    stderr: u64,
    /// Of the whole command.
    stored: u64,
}

fn open(t: &Transaction, host: &str, id: &Id) -> Result<Option<Open>> {
    let query = "select h.command, h.name, h.stdout_here, h.stderr_here, c.stored
         from command_hosts h join commands c on c.number = h.command
         where c.id = ?2 and h.answered = 0 and h.sent_at is not null
         and h.host = (select number from hosts where id = ?1 and state = 'joined')";
    let row = |row: &Row| {
        Ok(Open {
            command: row.get(0)?,
            name: row.get(1)?,
            stdout: row.get::<_, i64>(2)?.unsigned_abs(),
            stderr: row.get::<_, i64>(3)?.unsigned_abs(),
            stored: row.get::<_, i64>(4)?.unsigned_abs(),
        })
    };
    let mut query = t.prepare_cached(query)?;
    Ok(query.query_row([host, id.as_str()], row).optional()?)
}

/// How a number that a host names is stored, whatever it is.
fn number(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX / 4)
}

impl Db {
    /// Like [`Db::change`], and it is on the disk when this returns, also if the power goes.
    fn change_for_good<T>(&self, work: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut connection = lock(&self.connection);
        connection.pragma_update(None, "synchronous", "full")?;
        let result = (|| {
            let t = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = work(&t)?;
            t.commit()?;
            Ok(result)
        })();
        connection.pragma_update(None, "synchronous", "normal")?;
        result
    }

    /// Several queries that all see the same moment.
    fn look<T>(&self, work: impl FnOnce(&Transaction) -> Result<T>) -> Result<T> {
        let mut connection = lock(&self.connection);
        work(&connection.transaction()?)
    }

    /// The names and IDs of all hosts that have joined.
    pub fn joined(&self) -> Result<Vec<(String, String)>> {
        let connection = lock(&self.connection);
        let mut query = connection
            .prepare_cached("select name, id from hosts where state = 'joined' order by name")?;
        let hosts = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(hosts.collect::<rusqlite::Result<_>>()?)
    }

    /// Write down a command for these hosts, together with its entry in the audit log. Nothing is sent by this.
    ///
    /// `may` says whether whoever sends it may do so on the host of this name.
    pub fn add_command(
        &self,
        by: &By,
        new: &New,
        may: impl Fn(&str) -> bool,
    ) -> Result<Result<Id, String>> {
        let now = now();
        let id = Id::random()?;
        self.change(|t| {
            let count = |more: &str, of: &str| -> Result<i64> {
                let query = format!(
                    "select count(distinct h.command) from command_hosts h
                     join commands c on c.number = h.command
                     where h.state in ('waiting', 'running') and {more}"
                );
                Ok(t.query_row(&query, [of], |row| row.get(0))?)
            };
            if count("?1 = ''", "")? >= MOST_AT_ONCE {
                return Ok(Err(format!("{MOST_AT_ONCE} commands wait or run already")));
            }
            if let Some(token) = new.token
                && count("c.token = ?1", token)? >= MOST_WITH_TOKEN
            {
                let why = format!(
                    "{MOST_WITH_TOKEN} commands that came with this access token wait or run already"
                );
                return Ok(Err(why));
            }
            let who = match new.token {
                Some(_) => format!("access token {}", by.who),
                None => by.who.clone(),
            };
            t.execute(
                "insert into commands (id, text, sensitive, who, token, made_at, until, timeout)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id.as_str(),
                    new.text,
                    new.sensitive,
                    who,
                    new.token,
                    now,
                    now.saturating_add(number(new.wait)),
                    number(new.timeout)
                ],
            )?;
            let command = t.last_insert_rowid();
            let mut insert = t.prepare_cached(
                "insert into command_hosts (command, name, host, state)
                 select ?1, name, number, 'waiting' from hosts where name = ?2 and state = 'joined'
                 on conflict do nothing",
            )?;
            for host in new.hosts {
                // The same answer in both cases, or a token would learn which hosts there are.
                if !may(host) || insert.execute(params![command, host])? != 1 {
                    let host = plain(host, 100);
                    return Err(Missing(format!("there is no host {host}")).into());
                }
            }
            if new.hosts.is_empty() {
                bail!("a command without a host");
            }
            let text = match new.sensitive {
                true => "(sensitive)",
                false => new.text,
            };
            let hosts = match new.hosts.split_at_checked(20) {
                Some((first, rest)) if !rest.is_empty() => {
                    format!("{} and {} more", first.join(", "), rest.len())
                }
                _ => new.hosts.join(", "),
            };
            note(t, by, RUN, &hosts, &format!("{}: {text}", id.as_str()))?;
            Ok(Ok(id))
        })
        .or_else(|e| match e.downcast::<Missing>() {
            Ok(Missing(why)) => Ok(Err(why)),
            Err(e) => Err(e),
        })
    }

    /// End what is too late or no longer allowed. Returns whether anything waits or runs at all.
    pub fn end_commands(&self) -> Result<bool> {
        let going_on =
            "select exists (select 1 from command_hosts where state in ('waiting', 'running'))
             or exists (select 1 from commands where sensitive and text is not null)";
        // Nearly always the answer is no, and then nobody has to wait for this.
        if !self.look(|t| Ok(t.query_row(going_on, [], |row| row.get::<_, bool>(0))?))? {
            return Ok(false);
        }
        let now = now();
        self.change(|t| {
            let without_token = "command in (select number from commands c where c.token is not null
                and not exists (select 1 from tokens t where t.hash = c.token and t.until > ?1))";
            t.execute(
                "update command_hosts set state = 'expired', error = null where state = 'waiting'
                 and command in (select number from commands where until <= ?1)",
                [now],
            )?;
            t.execute(
                &format!(
                    "update command_hosts set state = 'canceled', error = 'the access token has expired'
                     where state = 'waiting' and {without_token}"
                ),
                [now],
            )?;
            t.execute(
                &format!(
                    "update command_hosts set cancel = 1
                     where state = 'running' and cancel = 0 and {without_token}"
                ),
                [now],
            )?;
            t.execute(
                "update command_hosts set state = 'unknown', error = 'the host did not say how it ended'
                 where state = 'running' and sent_at + ?2 +
                     (select timeout from commands where number = command) < ?1",
                [now, LATE],
            )?;
            forget_secrets(t)?;
            Ok(t.query_row(going_on, [], |row| row.get(0))?)
        })
    }

    /// Mark what waits for these hosts as sent, and return it. **Only what this returns may be sent, and only once**: it is on the disk
    /// before, so that no restart can lead to the same again.
    ///
    /// Whatever may have changed since the command was made counts here: whether the host is still in the list, whether it is too late,
    /// and whether the access token still works and has the right for this host. `glob` is the same as `fits`, as a scope can hold none
    /// of its other signs; a test compares the two.
    pub fn let_out(&self, hosts: &[String]) -> Result<Vec<(String, Arc<Order>)>> {
        let waits = "select exists (select 1 from command_hosts where state = 'waiting')";
        if hosts.is_empty() || !self.look(|t| Ok(t.query_row(waits, [], |row| row.get(0))?))? {
            return Ok(vec![]);
        }
        let now = now();
        let ids = serde_json::to_string(hosts)?;
        self.change_for_good(|t| {
            let mut update = t.prepare_cached(
                "update command_hosts set state = 'running', sent_at = ?1, error = null
                 where state = 'waiting' and exists (
                     select 1 from hosts h join commands c on c.number = command_hosts.command
                     where h.number = command_hosts.host and h.state = 'joined'
                     and h.id in (select value from json_each(?2))
                     and c.until > ?1 and c.text is not null
                     and (c.token is null or exists (
                         select 1 from tokens t join rights r on r.token = t.name
                         where t.hash = c.token and t.until > ?1
                         and r.action = 'run_commands' and h.name glob r.scope)))
                 returning command, (select id from hosts where number = host)",
            )?;
            let out = update.query_map(params![now, ids], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let out: Vec<(i64, String)> = out.collect::<rusqlite::Result<_>>()?;
            let mut orders: HashMap<i64, Arc<Order>> = HashMap::new();
            let mut query = t.prepare_cached(
                "select id, text, who, sensitive, until, timeout from commands where number = ?1",
            )?;
            for command in out
                .iter()
                .map(|(command, _)| *command)
                .collect::<HashSet<_>>()
            {
                let order = query.query_row([command], |row| {
                    Ok(Order {
                        id: from_word(row.get(0)?)?,
                        command: row.get(1)?,
                        who: row.get(2)?,
                        sensitive: row.get(3)?,
                        start_within: (row.get::<_, i64>(4)? - now).unsigned_abs(),
                        timeout: row.get::<_, i64>(5)?.unsigned_abs(),
                    })
                })?;
                orders.insert(command, Arc::new(order));
            }
            let with_order = |(command, host)| Some((host, orders.get(&command)?.clone()));
            Ok(out.into_iter().filter_map(with_order).collect())
        })
    }

    /// Say why a command does not go to hosts that seem to be there.
    pub fn hold_back(&self, hosts: &[String], why: &str) -> Result<()> {
        let ids = serde_json::to_string(hosts)?;
        self.change(|t| {
            t.execute(
                "update command_hosts set error = ?2 where state = 'waiting' and error is null
                 and host in (select number from hosts where id in (select value from json_each(?1)))",
                [&ids, why],
            )?;
            Ok(())
        })
    }

    /// The last look before a command that was let out is written to the connection. It may have been canceled or its host removed since.
    /// One that was canceled was then never sent.
    pub fn may_go(&self, host: &str, id: &Id) -> Result<bool> {
        self.change(|t| {
            let Some(open) = open(t, host, id)? else {
                return Ok(false);
            };
            let stopped = t
                .prepare_cached(
                    "update command_hosts set state = 'canceled', answered = 1
                     where command = ?1 and name = ?2 and cancel > 0",
                )?
                .execute(params![open.command, open.name])?;
            if stopped > 0 {
                forget_secrets(t)?;
            }
            Ok(stopped == 0)
        })
    }

    /// The commands to stop on these hosts, each once.
    pub fn stops(&self, hosts: &[String]) -> Result<Vec<(String, Id)>> {
        let any =
            "select exists (select 1 from command_hosts where state = 'running' and cancel = 1)";
        if !self.look(|t| Ok(t.query_row(any, [], |row| row.get(0))?))? {
            return Ok(vec![]);
        }
        let ids = serde_json::to_string(hosts)?;
        self.change(|t| {
            let mut update = t.prepare_cached(
                "update command_hosts set cancel = 2 where state = 'running' and cancel = 1
                 and host in (select number from hosts where id in (select value from json_each(?1)))
                 returning (select id from hosts where number = host),
                     (select id from commands where number = command)",
            )?;
            let stops = update.query_map([ids], |row| Ok((row.get(0)?, from_word(row.get(1)?)?)))?;
            Ok(stops.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// What to ask a host that has just connected: how it stands with all that it was sent and has not answered.
    pub fn unanswered(&self, host: &str) -> Result<Vec<ToHost>> {
        self.look(|t| {
            let mut query = t.prepare_cached(
                "select c.id, h.stdout_here, h.stderr_here, h.cancel, c.stored
                 from command_hosts h join commands c on c.number = h.command
                 where h.answered = 0 and h.sent_at is not null
                 and h.host = (select number from hosts where id = ?1 and state = 'joined')
                 order by c.number desc limit 1000",
            )?;
            let mut rows = query.query([host])?;
            let mut messages = vec![];
            while let Some(row) = rows.next()? {
                let id: Id = from_word(row.get(0)?)?;
                let size = |n: i64| n.unsigned_abs();
                messages.push(ToHost::Want {
                    id: id.clone(),
                    stdout: size(row.get(1)?),
                    stderr: size(row.get(2)?),
                    enough: size(row.get(4)?) >= MOST_OF_ONE,
                });
                if row.get::<_, i64>(3)? > 0 {
                    messages.push(ToHost::Stop { id });
                }
            }
            Ok(messages)
        })
    }

    /// Keep a piece of the output of a command, if it is the next one of a command that this host was sent and has not answered.
    /// `room` says whether there is space on the disk. Returns what to answer.
    pub fn add_output(
        &self,
        host: &str,
        id: &Id,
        stream: Stream,
        at: u64,
        mut data: &[u8],
        room: bool,
    ) -> Result<Option<ToHost>> {
        self.change(|t| {
            let Some(mut open) = open(t, host, id)? else {
                return Ok(None);
            };
            let (here, column) = match stream {
                Stream::Stdout => (&mut open.stdout, "stdout_here"),
                Stream::Stderr => (&mut open.stderr, "stderr_here"),
            };
            let left = MOST_KEPT.saturating_sub(*here);
            data = &data[..data.len().min(usize::try_from(left)?)];
            let fits = at == *here;
            let both = open.stdout + open.stderr;
            let mut enough = !room;
            if open.stored + data.len() as u64 > MOST_OF_ONE {
                enough = true;
                let left = BEGINNING.saturating_sub(both);
                data = &data[..data.len().min(usize::try_from(left)?)];
            }
            if fits && room && !data.is_empty() {
                let size = data.len() as u64;
                t.prepare_cached(
                    "insert into command_output (command, name, stream, data) values (?1, ?2, ?3, ?4)",
                )?
                .execute(params![open.command, open.name, word(&stream)?, data])?;
                t.prepare_cached(&format!(
                    "update command_hosts set {column} = {column} + ?3 where command = ?1 and name = ?2"
                ))?
                .execute(params![open.command, open.name, number(size)])?;
                t.prepare_cached("update commands set stored = stored + ?2 where number = ?1")?
                    .execute([open.command, number(size)])?;
                match stream {
                    Stream::Stdout => open.stdout += size,
                    Stream::Stderr => open.stderr += size,
                }
            }
            Ok(Some(ToHost::Want {
                id: id.clone(),
                stdout: open.stdout,
                stderr: open.stderr,
                enough,
            }))
        })
    }

    /// Keep the result of a command, once. Returns whether it counted: not if this host was never sent it, or has answered before.
    pub fn add_result(&self, host: &str, id: &Id, done: &Done) -> Result<bool> {
        self.change(|t| {
            let Some(open) = open(t, host, id)? else {
                return Ok(false);
            };
            t.prepare_cached(
                "update command_hosts set state = ?3, answered = 1, code = ?4, error = ?5,
                     duration_ms = ?6, stdout = max(?7, stdout_here), stderr = max(?8, stderr_here)
                 where command = ?1 and name = ?2",
            )?
            .execute(params![
                open.command,
                open.name,
                word(&State::of(done))?,
                done.code,
                done.error.as_ref().map(|e| plain(e, 300)),
                number(done.duration_ms),
                number(done.stdout),
                number(done.stderr),
            ])?;
            forget_secrets(t)?;
            Ok(true)
        })
    }

    /// The number of the command whose ID begins like this. With an access token, only one that came with it.
    pub fn command(&self, start: &str, token: Option<&str>) -> Result<Result<i64, String>> {
        let connection = lock(&self.connection);
        let mut query = connection.prepare_cached(
            "select number from commands where substr(id, 1, length(?1)) = ?1
             and (?2 is null or token = ?2) limit 2",
        )?;
        let found = query.query_map(params![start, token], |row| row.get(0))?;
        let found: Vec<i64> = found.collect::<rusqlite::Result<_>>()?;
        Ok(match found[..] {
            [one] => Ok(one),
            [] => Err(format!("there is no command {start}")),
            _ => Err(format!(
                "several commands begin with {start}; give more of the ID"
            )),
        })
    }

    /// How a command stands, and its output after this number.
    pub fn progress(&self, command: i64, after: i64) -> Result<Standing> {
        self.look(|t| {
            let query = format!("select {SENT} from commands c where number = ?1");
            let sent = t.prepare_cached(&query)?.query_row([command], sent)?;
            let mut query = t.prepare_cached(
                "select c.name, c.state, c.code, c.error, c.duration_ms, c.stdout, c.stderr,
                     c.stdout_here, c.stderr_here, h.id
                 from command_hosts c left join hosts h on h.number = c.host
                 where c.command = ?1 order by c.name",
            )?;
            let mut rows = query.query([command])?;
            let (mut hosts, mut ids) = (vec![], vec![]);
            while let Some(row) = rows.next()? {
                let size = |n: i64, here: i64| n.max(here).unsigned_abs();
                hosts.push(OnHost {
                    name: row.get(0)?,
                    state: from_word(row.get(1)?)?,
                    online: None,
                    code: row.get(2)?,
                    error: row.get(3)?,
                    duration_ms: row.get::<_, Option<i64>>(4)?.map(i64::unsigned_abs),
                    stdout_bytes: size(row.get(5)?, row.get(7)?),
                    stderr_bytes: size(row.get(6)?, row.get(8)?),
                });
                ids.push(row.get(9)?);
            }
            let mut query = t.prepare_cached(
                "select number, name, stream, data from command_output
                 where command = ?1 and number > ?2 order by number limit ?3",
            )?;
            let mut rows = query.query(params![command, after, number(PIECES as u64)])?;
            let (mut output, mut after) = (vec![], after);
            while let Some(row) = rows.next()? {
                after = row.get(0)?;
                output.push(Printed {
                    host: row.get(1)?,
                    stream: from_word(row.get(2)?)?,
                    data: caravel_protocol::commands::Bytes(row.get(3)?),
                });
            }
            Ok(Standing {
                progress: Progress {
                    sent,
                    hosts,
                    more: output.len() == PIECES,
                    output,
                    after,
                    mark: String::new(),
                },
                ids,
            })
        })
    }

    /// The last commands, the newest last. With an access token, only those that came with it.
    pub fn commands(&self, most: u32, token: Option<&str>) -> Result<Vec<Listed>> {
        self.look(|t| {
            let query = format!(
                "select {SENT}, c.number from commands c where ?1 is null or c.token = ?1
                 order by c.number desc limit ?2"
            );
            let mut query = t.prepare(&query)?;
            let rows = query.query_map(params![token, most], |row| {
                Ok((sent(row)?, row.get::<_, i64>(7)?))
            })?;
            let mut count = t.prepare_cached(
                "select state, count(*) from command_hosts where command = ?1 group by state",
            )?;
            let mut commands = vec![];
            for row in rows {
                let (sent, number) = row?;
                let hosts = count.query_map([number], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?.unsigned_abs(),
                    ))
                })?;
                let hosts = hosts.collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
                commands.push(Listed { sent, hosts });
            }
            commands.reverse();
            Ok(commands)
        })
    }

    /// Cancel a command where it waits, and have it stopped where it runs. Returns its ID, or `None` if it is over.
    pub fn cancel(&self, by: &By, command: i64) -> Result<Option<Id>> {
        self.change(|t| {
            let waits = t.execute(
                "update command_hosts set state = 'canceled', error = null
                 where command = ?1 and state = 'waiting'",
                [command],
            )?;
            let runs = t.execute(
                "update command_hosts set cancel = max(cancel, 1) where command = ?1 and state = 'running'",
                [command],
            )?;
            if waits + runs == 0 {
                return Ok(None);
            }
            forget_secrets(t)?;
            let id = t.query_row("select id from commands where number = ?1", [command], |row| {
                from_word::<Id>(row.get(0)?)
            })?;
            note(t, by, "cancel command", id.as_str(), "")?;
            Ok(Some(id))
        })
    }

    /// Cancel all that waits, as commands are turned off.
    pub fn cancel_all(&self, why: &str) -> Result<usize> {
        self.change(|t| {
            let n = t.execute(
                "update command_hosts set state = 'canceled', error = ?1 where state = 'waiting'",
                [why],
            )?;
            forget_secrets(t)?;
            Ok(n)
        })
    }

    /// Delete old output, and the oldest if there is too much of it.
    pub fn clean_output(&self) -> Result<()> {
        let before = now().saturating_sub(KEEP);
        self.change(|t| {
            let forget = |command: i64| -> Result<()> {
                t.execute("delete from command_output where command = ?1", [command])?;
                t.execute(
                    "update commands set stored = 0 where number = ?1",
                    [command],
                )?;
                Ok(())
            };
            let mut query =
                t.prepare("select number from commands where stored > 0 and made_at < ?1")?;
            let old = query.query_map([before], |row| row.get(0))?;
            for command in old.collect::<rusqlite::Result<Vec<i64>>>()? {
                forget(command)?;
            }
            let all = "select coalesce(sum(stored), 0) from commands where stored > 0";
            let mut all: i64 = t.query_row(all, [], |row| row.get(0))?;
            if all <= MOST_OUTPUT {
                return Ok(());
            }
            let mut query =
                t.prepare("select number, stored from commands where stored > 0 order by number")?;
            let oldest = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            for command in oldest.collect::<rusqlite::Result<Vec<(i64, i64)>>>()? {
                if all <= LESS_OUTPUT {
                    break;
                }
                forget(command.0)?;
                all -= command.1;
            }
            Ok(())
        })
    }
}

/// A host that is not there, or that a token may not use.
#[derive(Debug)]
struct Missing(String);

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Missing {}

/// The action in the audit log. Its detail is the ID, a colon and the text.
const RUN: &str = "run command";

impl super::Entry {
    /// The same without the text of a command, for those who may not run any.
    pub fn without_command(mut self) -> Self {
        if self.action == RUN
            && let Some((id, _)) = self.detail.split_once(':')
        {
            self.detail.truncate(id.len());
        }
        self
    }
}

/// Have a copy of the database do nothing by itself: what waits in it was sent by the original meanwhile, or canceled.
pub fn disarm(copy: &Connection) -> Result<()> {
    let disarm = || -> rusqlite::Result<()> {
        copy.pragma_update(None, "secure_delete", true)?;
        copy.execute(
            "update command_hosts set state = 'canceled', error = 'the server was restored from a backup'
             where state = 'waiting'",
            [],
        )?;
        copy.execute("update commands set text = null where sensitive", [])?;
        Ok(())
    };
    disarm().context("canceling the commands in the copy")
}

#[cfg(test)]
mod tests {
    use caravel_protocol::commands::End;
    use caravel_protocol::messages::fits;

    use super::*;
    use crate::db::{Answer, Request};
    use crate::rights::{Action, Rights};

    struct Fleet {
        _dir: tempfile::TempDir,
        db: Db,
        /// The IDs of web1, web2 and db1.
        ids: Vec<String>,
    }

    fn by() -> By {
        By {
            who: "ada".into(),
            way: "test".into(),
        }
    }

    fn fleet() -> Fleet {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Db::open(&dir.path().join("x.db"), true).unwrap();
        let ids = ["web1", "web2", "db1"].map(|name| join(&db, name));
        Fleet {
            _dir: dir,
            db,
            ids: ids.into(),
        }
    }

    fn join(db: &Db, name: &str) -> String {
        let key = format!("{name}-{}", Id::random().unwrap().as_str());
        let request = Request {
            name,
            key: &key,
            address: "a",
            trusted: true,
        };
        match db.ask(&request).unwrap() {
            Answer::Joined { id, .. } => id,
            other => panic!("{other:?}"),
        }
    }

    impl Fleet {
        fn try_add(&self, hosts: &[&str], token: Option<&str>) -> Result<Id, String> {
            let hosts: Vec<String> = hosts.iter().map(|h| h.to_string()).collect();
            let new = New {
                text: "echo secret",
                sensitive: false,
                wait: 600,
                timeout: 300,
                hosts: &hosts,
                token,
            };
            self.db.add_command(&by(), &new, |_| true).unwrap()
        }

        fn add(&self, hosts: &[&str]) -> Id {
            self.try_add(hosts, None).unwrap()
        }

        fn sql(&self, sql: &str) {
            lock(&self.db.connection).execute_batch(sql).unwrap();
        }

        fn number(&self, sql: &str) -> i64 {
            lock(&self.db.connection)
                .query_row(sql, [], |row| row.get(0))
                .unwrap()
        }

        /// The IDs of the commands that go out, and the hosts that get them.
        fn out(&self) -> Vec<(String, Id)> {
            let out = self.db.let_out(&self.ids).unwrap();
            let mut out: Vec<_> = out.into_iter().map(|(h, o)| (h, o.id.clone())).collect();
            out.sort();
            out
        }

        fn states(&self, id: &Id) -> Vec<State> {
            let number = self.db.command(id.as_str(), None).unwrap().unwrap();
            let progress = self.db.progress(number, 0).unwrap().progress;
            progress.hosts.iter().map(|h| h.state).collect()
        }

        fn token(&self, name: &str, hash: &str, scope: &str) {
            let mut rights = Rights::default();
            rights.allow(Action::RunCommands, &[scope.into()]).unwrap();
            let time = std::time::Duration::from_secs(3600);
            let added = self.db.add_token(&by(), name, hash, &rights, time).unwrap();
            assert!(added.is_some());
        }

        fn remove_host(&self, id: &str) {
            let number = self.number(&format!("select number from hosts where id = '{id}'"));
            assert!(self.db.remove(&by(), number).unwrap());
        }
    }

    fn exit(code: i32) -> Done {
        Done {
            code: Some(code),
            error: None,
            ..Done::because(End::Exited, "")
        }
    }

    #[test]
    fn a_command_goes_out_once() {
        let f = fleet();
        let id = f.add(&["web1", "web2"]);
        // Only to hosts that are there.
        assert!(f.db.let_out(&[]).unwrap().is_empty());
        assert!(f.db.let_out(&["somebody".into()]).unwrap().is_empty());
        let one = f.db.let_out(&f.ids[..1]).unwrap();
        assert_eq!((one.len(), &one[0].0), (1, &f.ids[0]));
        assert_eq!(one[0].1.command, "echo secret");
        assert!((590..=600).contains(&one[0].1.start_within));
        assert_eq!(f.states(&id), [State::Running, State::Waiting]);
        // The rest, and then never again: not after a while, a new start of the server, or a wrong word of the host.
        assert_eq!(f.out(), [(f.ids[1].clone(), id.clone())]);
        for _ in 0..3 {
            assert!(f.out().is_empty());
            f.db.end_commands().unwrap();
        }
        f.sql("update command_hosts set sent_at = 0");
        f.db.end_commands().unwrap();
        assert_eq!(f.states(&id), [State::Unknown, State::Unknown]);
        assert!(f.out().is_empty());
        // What nobody expected any more is still taken.
        assert!(f.db.add_result(&f.ids[0], &id, &exit(0)).unwrap());
        assert_eq!(f.states(&id), [State::Ok, State::Unknown]);
    }

    #[test]
    fn nothing_goes_out_once_anything_speaks_against_it() {
        let f = fleet();
        f.token("laptop", "hash", "web*");
        let changes: [(&str, State); 6] = [
            ("update commands set until = unixepoch()", State::Expired),
            ("delete from tokens", State::Canceled),
            ("update tokens set until = unixepoch()", State::Canceled),
            // These cannot be done from outside, and yet nothing goes out.
            ("update rights set scope = 'db*'", State::Waiting),
            ("update rights set action = 'read_facts'", State::Waiting),
            (
                "update hosts set state = 'refused' where name = 'web1'",
                State::Waiting,
            ),
        ];
        for (sql, state) in changes {
            let id = f.try_add(&["web1"], Some("hash")).unwrap();
            f.sql(sql);
            assert!(f.out().is_empty(), "{sql}");
            f.db.end_commands().unwrap();
            assert_eq!(f.states(&id), [state], "{sql}");
            assert!(f.out().is_empty(), "{sql}");
            f.sql("delete from commands; update hosts set state = 'joined'; delete from tokens;");
            f.token("laptop", "hash", "web*");
        }
        // The same without any of that.
        let id = f.try_add(&["web1"], Some("hash")).unwrap();
        assert_eq!(f.out(), [(f.ids[0].clone(), id)]);
    }

    #[test]
    fn a_removed_token_takes_its_commands_along() {
        let f = fleet();
        f.token("laptop", "hash", "*");
        let theirs = f.try_add(&["web1", "web2"], Some("hash")).unwrap();
        let other = f.add(&["db1"]);
        f.db.let_out(&f.ids[..1]).unwrap();
        assert!(f.db.remove_token(&by(), "laptop").unwrap());
        assert_eq!(f.states(&theirs), [State::Running, State::Canceled]);
        // Another one of the same name is not the same.
        f.token("laptop", "another", "*");
        assert_eq!(f.out(), [(f.ids[2].clone(), other)]);
        assert_eq!(
            f.db.stops(&f.ids).unwrap(),
            [(f.ids[0].clone(), theirs.clone())]
        );
        assert!(f.db.stops(&f.ids).unwrap().is_empty(), "it was told once");
        // A host that comes back is told again.
        let asked = serde_json::to_string(&f.db.unanswered(&f.ids[0]).unwrap()).unwrap();
        assert!(
            asked.contains("\"want\"") && asked.contains("\"stop\""),
            "{asked}"
        );
        assert!(
            f.db.command(theirs.as_str(), Some("another"))
                .unwrap()
                .is_err()
        );
        assert!(f.db.commands(9, Some("another")).unwrap().is_empty());
        assert_eq!(f.db.commands(9, Some("hash")).unwrap().len(), 1);
    }

    #[test]
    fn a_removed_host_gets_nothing_and_says_nothing() {
        let f = fleet();
        let waits = f.add(&["web1"]);
        f.remove_host(&f.ids[0]);
        assert_eq!(f.states(&waits), [State::Canceled]);
        let runs = f.add(&["web2"]);
        assert_eq!(f.out().len(), 1);
        assert!(f.db.may_go(&f.ids[1], &runs).unwrap());
        f.remove_host(&f.ids[1]);
        // Between the time that it was let out and the connection.
        assert!(!f.db.may_go(&f.ids[1], &runs).unwrap());
        assert!(!f.db.add_result(&f.ids[1], &runs, &exit(0)).unwrap());
        let piece =
            f.db.add_output(&f.ids[1], &runs, Stream::Stdout, 0, b"x", true);
        assert!(piece.unwrap().is_none());
        assert_eq!(f.states(&runs), [State::Unknown]);
        // One with the same name is another host.
        let new = join(&f.db, "web2");
        assert!(f.db.unanswered(&new).unwrap().is_empty());
        assert!(!f.db.add_result(&new, &runs, &exit(0)).unwrap());
        assert_eq!(
            f.try_add(&["web1"], None).unwrap_err(),
            "there is no host web1"
        );
    }

    #[test]
    fn only_the_result_of_the_right_host_counts_and_only_once() {
        let f = fleet();
        let id = f.add(&["web1", "web2"]);
        // It was not sent yet.
        assert!(!f.db.add_result(&f.ids[0], &id, &exit(0)).unwrap());
        assert_eq!(f.db.let_out(&f.ids[..1]).unwrap().len(), 1);
        for (host, id) in [
            (&f.ids[1], &id),
            (&f.ids[2], &id),
            (&"nobody".to_string(), &id),
            (&f.ids[0], &Id::random().unwrap()),
        ] {
            assert!(!f.db.add_result(host, id, &exit(0)).unwrap());
            let piece = f.db.add_output(host, id, Stream::Stdout, 0, b"x", true);
            assert!(piece.unwrap().is_none());
        }
        assert_eq!(f.states(&id), [State::Running, State::Waiting]);
        assert!(f.db.add_result(&f.ids[0], &id, &exit(7)).unwrap());
        for second in [exit(0), exit(7), Done::because(End::Refused, "no")] {
            assert!(!f.db.add_result(&f.ids[0], &id, &second).unwrap());
        }
        assert_eq!(f.states(&id), [State::Failed, State::Waiting]);
        let late =
            f.db.add_output(&f.ids[0], &id, Stream::Stdout, 0, b"x", true);
        assert!(late.unwrap().is_none());
        assert_eq!(f.number("select count(*) from command_output"), 0);
    }

    #[test]
    fn canceling_stops_what_waits_and_what_runs() {
        let f = fleet();
        let id = f.add(&["web1", "web2"]);
        let number = f.db.command(&id.as_str()[..6], None).unwrap().unwrap();
        f.db.let_out(&f.ids[..1]).unwrap();
        assert_eq!(f.db.cancel(&by(), number).unwrap(), Some(id.clone()));
        assert_eq!(f.states(&id), [State::Running, State::Canceled]);
        assert!(f.out().is_empty());
        assert!(!f.db.add_result(&f.ids[1], &id, &exit(0)).unwrap());
        // It was let out, and is still behind something else on its way to the connection.
        assert!(!f.db.may_go(&f.ids[0], &id).unwrap());
        assert_eq!(f.states(&id), [State::Canceled, State::Canceled]);
        assert!(!f.db.add_result(&f.ids[0], &id, &exit(0)).unwrap());
        assert_eq!(f.db.cancel(&by(), number).unwrap(), None);
        // What the host says counts if the command was over before it heard.
        let id = f.add(&["web1"]);
        f.out();
        let number = f.db.command(id.as_str(), None).unwrap().unwrap();
        f.db.cancel(&by(), number).unwrap();
        assert!(f.db.add_result(&f.ids[0], &id, &exit(0)).unwrap());
        assert_eq!(f.states(&id), [State::Ok]);
    }

    #[test]
    fn output_is_in_order_and_has_an_end() {
        let f = fleet();
        let id = f.add(&["web1", "web2"]);
        f.out();
        let add = |host: usize, stream, at, data: &[u8], room| match f.db.add_output(
            &f.ids[host],
            &id,
            stream,
            at,
            data,
            room,
        ) {
            Ok(Some(ToHost::Want {
                stdout,
                stderr,
                enough,
                ..
            })) => (stdout, stderr, enough),
            other => panic!("{other:?}"),
        };
        use Stream::*;
        assert_eq!(add(0, Stdout, 0, b"abc", true), (3, 0, false));
        // The same again, one from the future, and numbers that are absurd.
        for at in [0, 2, 4, u64::MAX] {
            assert_eq!(add(0, Stdout, at, b"xyz", true), (3, 0, false));
        }
        assert_eq!(add(0, Stderr, 0, b"e", true), (3, 1, false));
        assert_eq!(add(0, Stdout, 3, b"d", false), (3, 1, true), "a full disk");
        let much = vec![b'x'; 3 * 1024 * 1024];
        assert_eq!(add(0, Stdout, 3, &much, true), (MOST_KEPT, 1, false));
        assert_eq!(add(0, Stdout, MOST_KEPT, b"x", true).0, MOST_KEPT);
        // Another host after the command has had its share.
        f.sql("update commands set stored = 100 * 1024 * 1024");
        assert_eq!(add(1, Stderr, 0, &much, true), (0, 4096, true));
        assert_eq!(add(1, Stdout, 0, b"x", true), (0, 4096, true));
        let number = f.db.command(id.as_str(), None).unwrap().unwrap();
        let progress = f.db.progress(number, 0).unwrap().progress;
        assert!(progress.output[0].data.0 == b"abc" && progress.output[0].host == "web1");
        // Absurd numbers of a host do no harm.
        let done = Done {
            stdout: u64::MAX,
            duration_ms: u64::MAX,
            error: Some("\u{1b}[2J".repeat(1000)),
            ..exit(0)
        };
        assert!(f.db.add_result(&f.ids[1], &id, &done).unwrap());
        let progress = f.db.progress(number, 0).unwrap().progress;
        let error = progress.hosts[1].error.clone().unwrap();
        assert!(error.len() < 3000 && !error.contains('\u{1b}'), "{error}");
    }

    #[test]
    fn old_output_goes_and_results_stay() {
        let f = fleet();
        let commands: Vec<Id> = (0..3).map(|_| f.add(&["web1"])).collect();
        f.out();
        for id in &commands {
            let kept =
                f.db.add_output(&f.ids[0], id, Stream::Stdout, 0, b"x", true);
            assert!(kept.unwrap().is_some());
            f.db.add_result(&f.ids[0], id, &exit(0)).unwrap();
        }
        f.sql("update commands set stored = 500000000");
        f.db.clean_output().unwrap();
        assert_eq!(f.number("select min(command) from command_output"), 3);
        f.sql("update commands set made_at = 0");
        f.db.clean_output().unwrap();
        assert_eq!(f.number("select count(*) from command_output"), 0);
        assert_eq!(f.number("select sum(stored) from commands"), 0);
        for id in &commands {
            assert_eq!(f.states(id), [State::Ok]);
        }
    }

    #[test]
    fn the_text_of_a_sensitive_command_goes_when_it_is_over() {
        let f = fleet();
        let hosts = ["web1".to_string(), "web2".to_string()];
        let new = New {
            text: "mysql -pHUNTER2",
            sensitive: true,
            wait: 600,
            timeout: 300,
            hosts: &hosts,
            token: None,
        };
        let id = f.db.add_command(&by(), &new, |_| true).unwrap().unwrap();
        let texts = "select count(*) from commands where text is not null";
        f.db.let_out(&f.ids[..1]).unwrap();
        f.db.add_result(&f.ids[0], &id, &exit(0)).unwrap();
        assert_eq!(f.number(texts), 1, "web2 still needs it");
        let number = f.db.command(id.as_str(), None).unwrap().unwrap();
        assert!(
            f.db.progress(number, 0)
                .unwrap()
                .progress
                .sent
                .command
                .is_none()
        );
        assert!(f.db.commands(1, None).unwrap()[0].sent.command.is_none());
        // However the last one ends.
        f.remove_host(&f.ids[1]);
        f.db.end_commands().unwrap();
        assert_eq!(f.number(texts), 0);
        let log = serde_json::to_string(&f.db.audit(None, 100).unwrap()).unwrap();
        assert!(
            !log.contains("HUNTER2") && log.contains("(sensitive)"),
            "{log}"
        );
        // Nor is it left in the files of the database.
        f.sql("pragma wal_checkpoint(truncate)");
        let file = std::fs::read(f._dir.path().join("x.db")).unwrap();
        assert!(!file.windows(7).any(|w| w == b"HUNTER2"));
    }

    #[test]
    fn nothing_waits_in_a_copy() {
        let f = fleet();
        let hosts = ["web1".to_string(), "web2".to_string()];
        let new = New {
            text: "echo HUNTER2",
            sensitive: true,
            wait: 600,
            timeout: 300,
            hosts: &hosts,
            token: None,
        };
        let id = f.db.add_command(&by(), &new, |_| true).unwrap().unwrap();
        f.db.let_out(&f.ids[..1]).unwrap();
        let path = f._dir.path().join("copy.db");
        f.db.copy(&path).unwrap();
        let file = std::fs::read(&path).unwrap();
        assert!(!file.windows(7).any(|w| w == b"HUNTER2"));
        let copy = Fleet {
            _dir: tempfile::TempDir::new().unwrap(),
            db: Db::open(&path, false).unwrap(),
            ids: f.ids.clone(),
        };
        assert!(copy.out().is_empty());
        // What was sent may still have a result.
        assert_eq!(copy.states(&id), [State::Running, State::Canceled]);
        assert!(copy.db.add_result(&f.ids[0], &id, &exit(0)).unwrap());
        // And in the original nothing has changed.
        assert_eq!(f.states(&id), [State::Running, State::Waiting]);
        assert_eq!(f.out().len(), 1);
    }

    #[test]
    fn there_are_only_so_many_at_once() {
        let f = fleet();
        f.token("laptop", "hash", "*");
        for _ in 0..MOST_WITH_TOKEN {
            f.try_add(&["web1"], Some("hash")).unwrap();
        }
        let error = f.try_add(&["web1"], Some("hash")).unwrap_err();
        assert!(error.contains("this access token"), "{error}");
        for _ in MOST_WITH_TOKEN..MOST_AT_ONCE {
            f.add(&["web1", "web2"]);
        }
        let error = f.try_add(&["web1"], None).unwrap_err();
        assert!(error.contains("100 commands"), "{error}");
        f.db.cancel_all("x").unwrap();
        f.try_add(&["web1"], Some("hash")).unwrap();
    }

    #[test]
    fn a_name_that_may_not_be_used_sounds_like_one_that_is_not_there() {
        let f = fleet();
        let add = |host: &str| {
            let hosts = ["web1".to_string(), host.to_string()];
            let new = New {
                text: "x",
                sensitive: false,
                wait: 600,
                timeout: 300,
                hosts: &hosts,
                token: None,
            };
            let may = |name: &str| fits("web*", name);
            f.db.add_command(&by(), &new, may).unwrap().unwrap_err()
        };
        assert_eq!(
            add("db1").replace("db1", "X"),
            add("web9").replace("web9", "X")
        );
        // Nothing is left of these.
        assert_eq!(f.number("select count(*) from commands"), 0);
        assert_eq!(
            f.number("select count(*) from audit where action = 'run command'"),
            0
        );
    }

    /// The query that lets commands out has the same idea of a scope as everything else.
    #[test]
    fn glob_is_the_same_as_fits() {
        let names = [
            "web1",
            "web",
            "web-1.example.org",
            "xweb1",
            "a.b",
            "a_b",
            "1",
            "wweb1b",
        ];
        let scopes = [
            "*",
            "web*",
            "*1",
            "web1",
            "w*b*",
            "**",
            "*.example.org",
            "a.b",
            "a_b",
            "web1*",
            "*eb*b",
            "",
            "a*",
            "?eb1",
            "[w]eb1",
        ];
        let f = fleet();
        let connection = lock(&f.db.connection);
        for (name, scope) in names.iter().flat_map(|n| scopes.map(|s| (n, s))) {
            let mut rights = Rights::default();
            if rights.allow(Action::RunCommands, &[scope.into()]).is_err() {
                continue;
            }
            let glob: bool = connection
                .query_row("select ?1 glob ?2", [name, &scope], |row| row.get(0))
                .unwrap();
            assert_eq!(glob, fits(scope, name), "{name} {scope}");
            assert_eq!(
                glob,
                rights.may(Action::RunCommands, name),
                "{name} {scope}"
            );
        }
    }
}
