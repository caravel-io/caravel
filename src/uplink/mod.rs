//! The connection of this host to `caravel-server`.
//!
//! `caravel agent connect` is a process of its own, which the agent starts: a server that is slow,
//! or gone, must never hold up a run. Runs only leave their reports in a folder, the outbox, and it
//! sends them from there.

use std::ffi::OsString;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{
    HELLO, Joined, MOST_FACTS, MOST_FOR_REPORT, MOST_PACKAGES, MOST_UNPACKED, refused,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use nix::sys::signal::{Signal, kill};
use nix::unistd::{Pid, Uid, getppid};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::commands::{self as orders, Folder};
use crate::config::{self, Server};
use crate::output;
use crate::report::Report;
use crate::resource::package;
use crate::state::{self, Lock};
use crate::time::{millis, now, readable};

pub mod access;
pub mod client;
mod commands;
pub mod enroll;
pub mod facts;
mod identity;
mod line;
pub mod modules;
pub mod releases;

use client::{Client, Failure, Trust};
use identity::Identity;
use line::{End, Line};

/// How many reports wait at most. The oldest go first: this is two days of runs.
const MOST_WAITING: usize = 100;
/// All hosts lose their connection when the server starts again, and come back within this time.
const SPREAD: Duration = Duration::from_secs(10);
/// A connection that lasts for less than this did not work.
const BRIEF: Duration = Duration::from_secs(60);
/// How often a host that waits asks whether it has been approved.
const ASK: Duration = Duration::from_secs(15);

/// How the host stands with its server, for `caravel agent status`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Link {
    pub state: LinkState,
    #[serde(with = "time::serde::rfc3339")]
    pub since: OffsetDateTime,
    /// What the server calls this host, or is asked to.
    pub name: Option<String>,
    /// Of the key of this host, for whoever approves it.
    pub fingerprint: Option<String>,
    /// Whether the connection is open over which the server can reach this host.
    #[serde(default)]
    pub online: bool,
    pub error: Option<String>,
    pub reports_waiting: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    NotJoined,
    /// An admin has to approve it.
    Waiting,
    /// An admin did not approve it.
    Refused,
    Connected,
    Unreachable,
    /// The server no longer knows this host.
    Removed,
}

/// Such as `connected, as web1`.
impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.name.as_deref().unwrap_or_default();
        let since = readable(self.since);
        match self.state {
            LinkState::NotJoined => write!(f, "not joined; `sudo caravel agent enroll` does that")?,
            LinkState::Waiting => {
                let fingerprint = self.fingerprint.as_deref().unwrap_or_default();
                write!(
                    f,
                    "waiting for approval, as {name}, fingerprint {fingerprint}"
                )?;
            }
            LinkState::Refused => write!(f, "refused to let this host join, as {name}")?,
            LinkState::Connected if self.online => write!(f, "connected, as {name}")?,
            LinkState::Connected => write!(f, "connected for reports only, as {name}")?,
            LinkState::Unreachable => write!(f, "unreachable since {since}")?,
            LinkState::Removed => write!(f, "removed this host, {name}")?,
        }
        match self.reports_waiting {
            0 => {}
            1 => write!(f, ", 1 report waiting")?,
            n => write!(f, ", {n} reports waiting")?,
        }
        match &self.error {
            Some(error) => write!(f, ": {error}"),
            None => Ok(()),
        }
    }
}

/// How things stand with the server, for everyone to read.
pub const LINK: &str = "server.json";

fn link_file(state: &Path) -> PathBuf {
    state::file(state, LINK)
}

/// How things stand, for a host that has a server in its settings.
pub fn link(state: &Path) -> Result<Link> {
    let link: Option<Link> = state::read(&link_file(state))?;
    let mut link = link.unwrap_or_else(|| Link {
        state: LinkState::NotJoined,
        since: now(),
        name: None,
        fingerprint: None,
        online: false,
        error: None,
        reports_waiting: 0,
    });
    // Newer than what the file says, but only root can look there.
    if let Ok(waiting) = waiting(state) {
        link.reports_waiting = waiting.len();
    }
    Ok(link)
}

/// Write down how things stand, and say so if that is news.
fn note(
    state: &Path,
    new: LinkState,
    identity: Option<&Identity>,
    online: bool,
    error: Option<String>,
) -> Result<()> {
    if let Some(link) = write_link(state, new, identity, online, error)? {
        say!("server: {link}");
    }
    Ok(())
}

/// Write down how things stand, for everyone to read. Returns it if that is news.
fn write_link(
    state: &Path,
    new: LinkState,
    identity: Option<&Identity>,
    online: bool,
    error: Option<String>,
) -> Result<Option<Link>> {
    let old = link(state)?;
    let link = Link {
        state: new,
        since: if old.state == new { old.since } else { now() },
        name: identity.map(|i| i.name.clone()),
        fingerprint: identity
            .map(|i| i.fingerprint())
            .transpose()?
            .map(|f| f.to_string()),
        online,
        error,
        reports_waiting: waiting(state)?.len(),
    };
    let text = serde_json::to_vec_pretty(&link)?;
    if fs::read(link_file(state)).is_ok_and(|now| now == text) {
        return Ok(None);
    }
    output::write_file(&link_file(state), &text, 0o644)?;
    let news = old.state != new || old.online != online || old.error != link.error;
    Ok(news.then_some(link))
}

fn outbox(state: &Path) -> PathBuf {
    state.join("outbox")
}

/// The reports that wait, oldest first.
fn waiting(state: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(outbox(state)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).context("reading the outbox"),
    };
    let mut files = vec![];
    for entry in entries {
        let path = entry?.path();
        // Not one that is being written.
        if path.extension().is_some_and(|e| e == "gz") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// Leave the report of a run for the server, if this host has one. This never waits for the
/// network, and a problem here is no reason for the run to fail.
pub fn keep(state: &Path, report: &Report) {
    let keep = || -> Result<()> {
        // A user's own runs have a folder of their own, without an identity in it.
        // Settings with a mistake may name a server too, which should hear of that.
        let server = config::read().map(|config| config.server);
        let is_set = server.as_ref().map_or(true, Option::is_some);
        if !is_set || !Identity::file(state).exists() {
            return Ok(());
        }
        let folder = outbox(state);
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700).create(&folder)?;
        let file = folder.join(format!("{:015}-{}.gz", millis(), report.run_id));
        let packages = match server {
            // Whether they may be sent is not known.
            Err(_) | Ok(None) => None,
            Ok(Some(server)) if !server.package_info => Some(Value::Null),
            Ok(Some(_)) => packages(),
        };
        output::write_file(&file, &pack(report, packages)?, 0o600)?;
        let waiting = waiting(state)?;
        for old in waiting.iter().rev().skip(MOST_WAITING) {
            fs::remove_file(old)?;
        }
        Ok(())
    };
    if let Err(e) = keep() {
        complain!(
            "{} the server does not get this report: {e:#}",
            output::warning()
        );
    }
}

/// The installed packages. If they cannot be listed, the report goes without them.
fn packages() -> Option<Value> {
    let list = || -> Result<Option<Value>> {
        let Some(all) = package::all_installed()? else {
            return Ok(None);
        };
        if all.len() > MOST_PACKAGES {
            bail!("there are more than {MOST_PACKAGES}");
        }
        Ok(Some(serde_json::to_value(all)?))
    };
    list().unwrap_or_else(|e| {
        complain!(
            "{} the server does not get the list of packages: {e:#}",
            output::warning()
        );
        None
    })
}

/// A report as it is sent. What did not change is only counted, in `summary`.
fn pack(report: &Report, packages: Option<Value>) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(report)?;
    if let Some(packages) = packages {
        value["packages"] = packages;
    }
    if value["facts"].to_string().len() > MOST_FACTS {
        complain!(
            "{} the facts of this host are larger than {} KB, so the server does not get them; look for large facts of your own",
            output::warning(),
            MOST_FACTS / 1024
        );
    }
    if let Some(resources) = value["resources"].as_array_mut() {
        resources.retain(|r| r["status"] != "unchanged");
    }
    let text = serde_json::to_vec(&value)?;
    let mut packed = GzEncoder::new(vec![], Compression::default());
    packed.write_all(&text)?;
    let packed = packed.finish()?;
    if text.len() > MOST_UNPACKED || packed.len() > MOST_FOR_REPORT {
        bail!("it is too large");
    }
    Ok(packed)
}

/// The process that talks to the server, as the agent sees it.
#[derive(Default)]
pub struct Connection {
    process: Option<Child>,
    started: Option<Instant>,
}

impl Connection {
    /// Start it if there is a server, also after it ended. It ends by itself if there is none.
    pub fn tend(&mut self, program: &Path, arguments: Vec<OsString>, wanted: bool) {
        if let Some(process) = &mut self.process
            && matches!(process.try_wait(), Ok(None))
        {
            return;
        }
        self.process = None;
        let recently = |at: Instant| at.elapsed() < Duration::from_secs(30);
        if !wanted || self.started.is_some_and(recently) {
            return;
        }
        self.started = Some(Instant::now());
        // Ctrl+C is for the agent, which stops it.
        match Command::new(program)
            .args(arguments)
            .process_group(0)
            .spawn()
        {
            Ok(process) => self.process = Some(process),
            Err(e) => complain!("{} cannot start the connection: {e}", output::warning()),
        }
    }

    /// It can stop at any moment: a report that was not accepted is sent again.
    pub fn stop(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = kill(Pid::from_raw(process.id() as i32), Signal::SIGTERM);
            let _ = process.wait();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What stays from one turn to the next.
#[derive(Default)]
struct Session {
    /// The certificate that both of these show.
    certificate: Option<String>,
    client: Option<Client>,
    line: Option<Line>,
    /// Why there is no open connection, if that is not over in a moment.
    without: Option<String>,
    /// Not to open one before this.
    later: Option<Instant>,
    /// Connections in a row that ended soon, or never began.
    brief: u32,
    failures: u32,
}

impl Session {
    fn is_online(&self) -> bool {
        self.line.as_ref().is_some_and(Line::is_open)
    }

    /// Whether the open connection ended by itself.
    fn has_ended(&self) -> bool {
        self.line.is_some() && !self.is_online()
    }

    fn close(&mut self) {
        self.client = None;
        self.line = None;
        self.without = None;
        self.later = None;
    }

    /// Go without an open connection for a while.
    fn wait(&mut self, why: &str, time: Duration) {
        self.without = Some(why.into());
        self.later = Some(Instant::now() + time);
    }

    /// Clear up after a connection that ended, and say how long to wait for the next turn.
    fn after(&mut self) -> Duration {
        let Some(line) = self.line.take() else {
            return Duration::ZERO;
        };
        let age = line.age();
        match line.end() {
            End::Removed => return Duration::ZERO,
            End::Replaced => {
                let why =
                    "another machine uses the identity of this host, and is connected instead";
                self.wait(why, HELLO);
                return Duration::ZERO;
            }
            End::Gone if age >= BRIEF => {
                self.brief = 0;
                return random(SPREAD);
            }
            End::Gone => {}
        }
        self.brief += 1;
        let pause = delay(self.brief);
        if self.brief > 2 {
            self.wait("the open connection breaks again and again", pause);
            return Duration::ZERO;
        }
        pause
    }
}

/// Send reports to the server for as long as there is one, and let it see that this host is there.
pub fn connect() -> Result<bool> {
    let state = state::dir()?;
    let Some(_alone) = Lock::only(&state, "connect.lock")? else {
        bail!("the agent does this already; see `caravel agent status`");
    };
    orders::remember_program()?;
    let parent = getppid();
    let mut server = None;
    let mut session = Session::default();
    loop {
        // A mistake in the settings is for the runs to report.
        if let Ok(config) = config::read()
            && config.server != server
        {
            server = config.server;
            session = Session::default();
            if let Some(server) = &server {
                warn_if_not_joined(&state, server);
            }
        }
        let Some(server) = &server else {
            return Ok(true);
        };
        let pause = {
            let _lock = identity::lock(&state)?;
            turn(&state, server, &mut session)?
        };
        let (mut until, seen) = (Instant::now() + pause, changed(&state));
        while Instant::now() < until {
            // The agent was killed, and cannot have stopped this.
            if getppid() != parent {
                return Ok(true);
            }
            if session.has_ended() {
                until = Instant::now() + session.after();
                continue;
            }
            let sends = session.failures == 0 && session.client.is_some();
            if (sends && !waiting(&state)?.is_empty()) || changed(&state) != seen {
                break;
            }
            sleep(Duration::from_secs(1).min(until.saturating_duration_since(Instant::now())));
        }
    }
}

/// Say so if nothing can be sent, as nobody would notice otherwise. Joining is done by root, so an agent of somebody else has not joined.
fn warn_if_not_joined(state: &Path, server: &Server) {
    if Identity::file(state).exists() {
        return;
    }
    let (warning, host) = (output::warning(), &server.host);
    match Uid::effective().is_root() {
        true => complain!(
            "{warning} this host has not joined {host}, so it sends no reports; `caravel agent enroll` does that"
        ),
        false => complain!(
            "{warning} the agent does not run as root, so it cannot use the connection to {host}, and sends no reports"
        ),
    }
}

/// Something that changes when `caravel agent enroll` was used, or the settings were changed.
fn changed(state: &Path) -> [Option<SystemTime>; 2] {
    [&Identity::file(state), config::path()]
        .map(|f| fs::metadata(f).and_then(|m| m.modified()).ok())
}

/// Do what there is to do, and say how long to wait before the next time.
fn turn(state: &Path, server: &Server, session: &mut Session) -> Result<Duration> {
    let Some(mut identity) = Identity::read(state)? else {
        session.close();
        note(state, LinkState::NotJoined, None, false, None)?;
        return Ok(HELLO);
    };
    if identity.is_of_another_machine() {
        say!(
            "this disk was copied from {}, so this host asks to join by itself",
            identity.name
        );
        identity = identity.anew(state)?;
    }
    if session.certificate != identity.certificate {
        session.close();
        session.certificate = identity.certificate.clone();
    }
    let result = match identity.certificate {
        None => ask(state, server, &mut identity),
        Some(_) => talk(state, server, &mut identity, session),
    };
    match result {
        Ok((new, pause)) => {
            session.failures = 0;
            let (online, why) = (session.is_online(), session.without.clone());
            let why = why.filter(|_| new == LinkState::Connected);
            note(state, new, Some(&identity), online, why)?;
            Ok(pause)
        }
        Err(Failure::Refused(refused::REMOVED, _)) if identity.certificate.is_some() => {
            session.close();
            Folder::of(state).stop_all()?;
            note(state, LinkState::Removed, Some(&identity), false, None)?;
            Ok(HELLO)
        }
        Err(e) => {
            // The next try is on a new connection.
            session.client = None;
            let (online, why) = (session.is_online(), Some(e.to_string()));
            note(state, LinkState::Unreachable, Some(&identity), online, why)?;
            session.failures += 1;
            Ok(delay(session.failures))
        }
    }
}

type Turn = Result<(LinkState, Duration), Failure>;

/// Ask whether an admin approved this host.
fn ask(state: &Path, server: &Server, identity: &mut Identity) -> Turn {
    let client = Client::new(server, Trust::Ca(&identity.ca))?;
    Ok(match enroll::ask(state, &client, identity, None)? {
        // On to the reports.
        Joined::Joined { .. } => (LinkState::Connected, Duration::ZERO),
        Joined::Waiting { .. } => (LinkState::Waiting, ASK),
        Joined::Refused => (LinkState::Refused, HELLO),
    })
}

/// Send what waits, and keep the connection open. If that does not work, say hello.
fn talk(state: &Path, server: &Server, identity: &mut Identity, session: &mut Session) -> Turn {
    if session.has_ended() {
        // Why it ended counts here too, such as that another machine is connected instead.
        let pause = session.after();
        session.later.get_or_insert(Instant::now() + pause);
    }
    if session.client.is_none() {
        session.client = Some(Client::new(server, Trust::Joined(identity))?);
    }
    let Some(client) = &session.client else {
        return Err(Failure::Unreachable("no connection".into()));
    };
    if identity.is_due() {
        identity.renew(state, client)?;
        // On to the same with the new certificate.
        return Ok((LinkState::Connected, Duration::ZERO));
    }
    let reports = waiting(state)?;
    let says_nothing = reports.is_empty();
    for file in reports {
        let report = match fs::read(&file) {
            Ok(report) => report,
            // Runs remove the oldest ones.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(anyhow::Error::from(e).into()),
        };
        match client.report(&report) {
            Ok(()) => {}
            // It will not be any better next time, and others wait behind it.
            Err(Failure::Refused(status, why)) if refused::is_for_good(status) => {
                complain!("{} the server refused a report: {why}", output::warning());
            }
            Err(e) => return Err(e),
        }
        match fs::remove_file(&file) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                return Err(anyhow::Error::from(e).into());
            }
            _ => {}
        }
    }
    if session.line.is_some() {
        // It may have ended just now. The next turn looks at why.
        let pause = if session.is_online() {
            HELLO
        } else {
            Duration::ZERO
        };
        return Ok((LinkState::Connected, pause));
    }
    if session.later.is_none_or(|later| later <= Instant::now()) {
        session.later = None;
        match Line::open(server, identity, state) {
            Ok(line) => {
                session.line = Some(line);
                session.without = None;
                return Ok((LinkState::Connected, HELLO));
            }
            Err(e @ Failure::Refused(refused::REMOVED, _)) => return Err(e),
            // Reports may work all the same. It counts as one that ended soon, as the server may just be starting again.
            Err(e) => {
                session.brief += 1;
                session.without = Some(e.to_string());
                session.later = Some(Instant::now() + delay(session.brief));
            }
        }
    }
    if says_nothing {
        client.hello()?;
    }
    let pause = (session.later).map(|later| later.saturating_duration_since(Instant::now()));
    Ok((LinkState::Connected, pause.map_or(HELLO, |p| p.min(HELLO))))
}

/// 5 seconds, then less and less often, up to 5 minutes. Partly random, so that not all hosts come
/// back at the same moment.
fn delay(failures: u32) -> Duration {
    let longest = 5000 * 2_u64.pow(failures.saturating_sub(1).min(6));
    let half = Duration::from_millis(longest.min(HELLO.as_millis() as u64) / 2);
    half + random(half)
}

/// Any time up to this one.
fn random(most: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() % 1000;
    most * random as u32 / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_up_to_a_limit() {
        for (failures, most) in [(1, 5), (2, 10), (3, 20), (7, 300), (1000, 300)] {
            let delay = delay(failures);
            let most = Duration::from_secs(most);
            assert!(delay <= most && delay >= most / 2, "{failures}: {delay:?}");
        }
    }
}
