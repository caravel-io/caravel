//! Commands on hosts. `docs/dev/SERVER_SECURITY.md` has the design, and what it has to hold out against.
//!
//! Whoever sends one only writes it to the database. [`send`] lets it out from there, and gives it to the open connection of each host.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use caravel_protocol::commands::{
    FoundHost, FromHost, Id, Listed, Look, MOST_FOR_ORDER, MOST_TIME, MOST_WAIT, MadeCommand,
    NamedCommand, NewCommand, Progress, ToHost, WantedHosts, check_text, start_of_id,
};
use caravel_protocol::messages::{fits, host_name, sha256};
use caravel_protocol::{complain, output, say};
use tokio::sync::Semaphore;
use tokio::time::{Instant, sleep, timeout};

use crate::db::commands::{New, Sender, Standing};
use crate::db::{By, Db};
use crate::http::{Failure, Peer, Shared, Who, body, by_token, work};
use crate::modules::store::has_room;
use crate::online::Errand;
use crate::rights::Action;
use crate::settings::Settings;

pub mod cli;

/// How often to look for what is new, if nobody says that there is something.
const LOOK: Duration = Duration::from_secs(1);
/// Between two looks, so that many hosts that connect at once lead to a few.
const PAUSE: Duration = Duration::from_millis(20);
/// How long an answer about a command waits for something new.
const WAIT: Duration = Duration::from_secs(2);
/// How long to wait for more output once there is some.
const GATHER: Duration = Duration::from_millis(500);
/// The most hosts that one command can name.
const MOST_HOSTS: usize = 50_000;

/// What the service needs for them.
pub(crate) struct Commands {
    /// `orchestration` in the settings.
    on: bool,
    state_dir: PathBuf,
    /// Output that is being stored. Whoever has no place is not read any further, so that TCP slows that host down.
    storing: Semaphore,
    /// People who watch a command from elsewhere.
    watching: Semaphore,
    full: AtomicBool,
}

impl Commands {
    pub fn new(settings: &Settings) -> Self {
        Self {
            on: settings.orchestration,
            state_dir: settings.state_dir.clone(),
            storing: Semaphore::new(64),
            watching: Semaphore::new(32),
            full: AtomicBool::new(false),
        }
    }

    /// Whether the disk has room for output. The database needs what is left for more important things.
    fn has_room(&self) -> bool {
        let folder = std::fs::File::open(&self.state_dir);
        let room = folder.is_ok_and(|folder| has_room(&folder, 1024 * 1024).unwrap_or(false));
        if !room && !self.full.swap(true, Ordering::Relaxed) {
            complain!(
                "{} the disk is nearly full, so the output of commands is not kept",
                output::warning()
            );
        }
        if room {
            self.full.store(false, Ordering::Relaxed);
        }
        room
    }
}

/// Send what waits, for as long as the service runs.
pub(crate) async fn send(app: Shared) {
    if !app.commands.on {
        let shared = app.clone();
        let canceled = work(move || {
            shared
                .db
                .cancel_all("commands are turned off on the server")
        });
        if let Ok(n @ 1..) = canceled.await {
            say!("commands are turned off, by `orchestration`; canceled what waited on {n} hosts");
        }
    }
    let mut cleaned = Instant::now();
    loop {
        let _ = timeout(LOOK, app.online.news.notified()).await;
        let shared = app.clone();
        let clean = cleaned.elapsed() > Duration::from_secs(5);
        if clean {
            cleaned = Instant::now();
        }
        let sending = work(move || {
            let (app, db) = (&shared, &shared.db);
            if !db.end_commands()? {
                return Ok(());
            }
            let (hosts, doubted) = app.online.for_commands();
            if app.commands.on {
                if !doubted.is_empty() {
                    db.hold_back(&doubted, "two machines use the identity of this host")?;
                }
                for (host, order) in db.let_out(&hosts)? {
                    app.online.pass(&host, Errand::Run(order));
                }
            }
            for (host, id) in db.stops(&app.online.ids())? {
                app.online.pass(&host, Errand::Stop(id));
            }
            // While something runs, there can be more output within an hour than there is room for.
            if clean {
                db.clean_output()?;
            }
            Ok(())
        });
        // This says itself what went wrong.
        if sending.await.is_err() {
            sleep(LOOK).await;
        }
        sleep(PAUSE).await;
    }
}

/// Use what a host says about a command, and return what to answer. Everything in it may be a lie: it only ever counts for a command that this
/// host was sent.
pub(crate) async fn hear(
    app: Shared,
    host: String,
    seat: u64,
    message: FromHost,
) -> Result<Option<ToHost>, Failure> {
    let storing = app.commands.storing.acquire().await;
    let _storing = storing.map_err(|_| Failure::busy())?;
    let shared = app.clone();
    work(move || {
        // It may have been replaced while this waited.
        if !shared.online.is_current(&host, seat) {
            return Ok(None);
        }
        match message {
            FromHost::Piece {
                id,
                stream,
                at,
                data,
            } => {
                let room = shared.commands.has_room();
                (shared.db).add_output(&host, &id, stream, at, &data.0, room)
            }
            FromHost::Done { id, done } => {
                shared.db.add_result(&host, &id, &done)?;
                // Also if it did not count, or the host would go on saying it.
                Ok(Some(ToHost::Stored { id }))
            }
        }
    })
    .await
}

/// Fill in who is online, and the mark that says whether anything has changed.
fn complete(standing: Standing, online: Option<&[String]>) -> anyhow::Result<Progress> {
    let Standing { mut progress, ids } = standing;
    let online: Option<std::collections::HashSet<&String>> = online.map(|ids| ids.iter().collect());
    for (host, id) in progress.hosts.iter_mut().zip(&ids) {
        host.online = online
            .as_ref()
            .map(|online| id.as_ref().is_some_and(|id| online.contains(id)));
    }
    progress.mark = hex::encode(sha256(&serde_json::to_vec(&progress.hosts)?));
    Ok(progress)
}

/// Refuse what cannot be sent, whatever way it comes. Returns the names of its hosts.
pub(crate) fn check(new: &NewCommand) -> Result<Vec<String>, String> {
    let say = |e: anyhow::Error| format!("{e:#}");
    check_text(&new.command).map_err(say)?;
    if !(1..=MOST_WAIT).contains(&new.wait) {
        return Err("a command can wait for 7 days at most".into());
    }
    if !(1..=MOST_TIME).contains(&new.timeout) {
        return Err("a command can run for 24 hours at most".into());
    }
    let hosts = new.hosts.iter().map(|host| host_name(host).map_err(say));
    let mut hosts = hosts.collect::<Result<Vec<_>, _>>()?;
    hosts.sort();
    hosts.dedup();
    if hosts.is_empty() || hosts.len() > MOST_HOSTS {
        return Err("name the hosts to run it on".into());
    }
    Ok(hosts)
}

/// Check what someone wants to run, and write it down. `on` is `orchestration` in the settings, which every way to send a command has to
/// obey.
pub(crate) fn add(
    db: &Db,
    on: bool,
    by: &By,
    new: &NewCommand,
    sender: &Sender,
    may: impl Fn(&str) -> bool,
) -> anyhow::Result<Result<Id, String>> {
    if !on {
        return Ok(Err("commands are turned off on this server".into()));
    }
    let hosts = match check(new) {
        Ok(hosts) => hosts,
        Err(why) => return Ok(Err(why)),
    };
    db.add_command(
        by,
        &New {
            text: &new.command,
            sensitive: new.sensitive,
            wait: new.wait,
            timeout: new.timeout,
            hosts: &hosts,
            sender,
        },
        may,
    )
}

/// The names and IDs of the hosts that these names and patterns fit, of those that `may` allows. A name that fits none is an error, in the
/// same words whether it does not exist or is not allowed.
pub(crate) fn matching(
    db: &Db,
    wanted: &[String],
    may: impl Fn(&str) -> bool,
) -> anyhow::Result<Result<Vec<(String, String)>, String>> {
    let wanted: Vec<String> = wanted.iter().map(|w| w.trim().to_lowercase()).collect();
    let mut all = db.joined()?;
    all.retain(|(name, _)| may(name));
    for wanted in &wanted {
        if !all.iter().any(|(name, _)| fits(wanted, name)) {
            let wanted = output::plain(wanted, 100);
            return Ok(Err(match wanted.contains('*') {
                true => format!("no host fits {wanted}"),
                false => format!("there is no host {wanted}"),
            }));
        }
    }
    all.retain(|(name, _)| wanted.iter().any(|w| fits(w, name)));
    if all.is_empty() {
        return Ok(Err("name the hosts to run it on".into()));
    }
    Ok(Ok(all))
}

/// The same, with who is online.
fn find(
    db: &Db,
    wanted: &[String],
    online: &[String],
    may: impl Fn(&str) -> bool,
) -> anyhow::Result<Result<Vec<FoundHost>, String>> {
    let online: std::collections::HashSet<&String> = online.iter().collect();
    let found = |(name, id)| FoundHost {
        name,
        online: online.contains(&id),
    };
    let all = matching(db, wanted, may)?;
    Ok(all.map(|all| all.into_iter().map(found).collect()))
}

// --- for people with an access token --------------------------------------------

fn refused(why: String) -> Failure {
    Failure(StatusCode::BAD_REQUEST, why)
}

/// The hash of the access token, if it may run anything at all.
fn token_of(who: &Who) -> Result<String, Failure> {
    let token = who.token.clone();
    let token = token.filter(|_| who.rights.may_some(Action::RunCommands));
    token.ok_or_else(|| {
        let why = "this access token may not run commands";
        Failure(StatusCode::FORBIDDEN, why.into())
    })
}

/// The largest request: a command, and the names of all hosts, which are seldom longer than this.
const MOST_FOR_REQUEST: usize = MOST_FOR_ORDER + MOST_HOSTS * 64;

async fn read<T: serde::de::DeserializeOwned>(from: Body) -> Result<T, Failure> {
    let bytes = body(from, MOST_FOR_REQUEST).await?;
    serde_json::from_slice(&bytes).map_err(|_| refused("this is not a valid request".into()))
}

pub(crate) async fn hosts(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    from: Body,
) -> Result<Json<Vec<FoundHost>>, Failure> {
    token_of(&who)?;
    let WantedHosts { hosts } = read(from).await?;
    let found = work(move || {
        let may = |name: &str| who.rights.may(Action::RunCommands, name);
        find(&app.db, &hosts, &app.online.ids(), may)
    });
    Ok(Json(found.await?.map_err(refused)?))
}

pub(crate) async fn run(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    Extension(peer): Extension<Peer>,
    from: Body,
) -> Result<Json<MadeCommand>, Failure> {
    let token = token_of(&who)?;
    let new: NewCommand = read(from).await?;
    let shared = app.clone();
    let made = work(move || {
        let by = by_token(&who.name, &peer);
        let name = who.name.split_once('/').map_or("", |(_, name)| name);
        let may = |name: &str| who.rights.may(Action::RunCommands, name);
        let on = shared.commands.on;
        add(
            &shared.db,
            on,
            &by,
            &new,
            &Sender::Token { hash: &token, name },
            may,
        )
    });
    let id = made.await?.map_err(refused)?;
    app.online.news.notify_one();
    Ok(Json(MadeCommand { id }))
}

/// The number of a command that came with this token. For others, the answer is the same as for one that does not exist.
fn own(db: &Db, id: &str, token: &str) -> anyhow::Result<Result<i64, String>> {
    match start_of_id(id) {
        Ok(id) => db.command(&id, Some(token)),
        Err(e) => Ok(Err(format!("{e:#}"))),
    }
}

pub(crate) async fn look(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    from: Body,
) -> Result<Json<Progress>, Failure> {
    let token = token_of(&who)?;
    let Look { id, after, mark } = read(from).await?;
    let shared = app.clone();
    let number = work(move || own(&shared.db, &id, &token)).await?;
    let number = number.map_err(refused)?;
    let start = Instant::now();
    loop {
        let shared = app.clone();
        let progress = {
            let watching = app.commands.watching.acquire().await;
            let _watching = watching.map_err(|_| Failure::busy())?;
            work(move || {
                let standing = shared.db.progress(number, after)?;
                complete(standing, Some(&shared.online.ids()))
            })
            .await?
        };
        let is_new = progress.mark != mark || !progress.output.is_empty();
        // A command that prints all the time would otherwise have the laptop ask more often than it may.
        let is_time = progress.more
            || progress.hosts.iter().all(|host| host.state.is_final())
            || start.elapsed() > GATHER;
        if is_new && is_time || start.elapsed() > WAIT {
            return Ok(Json(progress));
        }
        sleep(Duration::from_millis(100)).await;
    }
}

pub(crate) async fn list(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
) -> Result<Json<Vec<Listed>>, Failure> {
    let token = token_of(&who)?;
    let listed = work(move || app.db.commands(cli::LISTED, Some(&token)));
    Ok(Json(listed.await?))
}

pub(crate) async fn cancel(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    Extension(peer): Extension<Peer>,
    from: Body,
) -> Result<Json<MadeCommand>, Failure> {
    let token = token_of(&who)?;
    let NamedCommand { id } = read(from).await?;
    let shared = app.clone();
    let canceled = work(move || {
        let number = match own(&shared.db, &id, &token)? {
            Ok(number) => number,
            Err(why) => return Ok(Err(why)),
        };
        let by = by_token(&who.name, &peer);
        let canceled = shared.db.cancel(&by, number)?;
        Ok(canceled.ok_or_else(|| "this command is over already".to_string()))
    });
    let id = canceled.await?.map_err(refused)?;
    app.online.news.notify_one();
    Ok(Json(MadeCommand { id }))
}
