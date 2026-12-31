//! The connections that hosts keep open, and who is online. What they have to hold out against is in
//! `docs/dev/SERVER_SECURITY.md`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use caravel_protocol::commands::{FromHost, Id, MOST_AT_ONCE, MOST_KEPT, Order, PIECE, ToHost};
use caravel_protocol::messages::{HELLO, PING, SILENCE, closed};
use caravel_protocol::{complain, output};
use nix::unistd::Uid;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};
use tokio::time::{
    Instant, MissedTickBehavior, interval, interval_at, sleep, sleep_until, timeout,
};

use crate::commands;
use crate::db::{By, Host, SHARED_IDENTITY};
use crate::http::{PATIENCE, Shared, work};
use crate::limits::lock;
use crate::text::ago;

/// Messages of a host in a minute, pings and their answers included.
const MESSAGES: u32 = 6000;
/// The messages of a command that prints a lot. The host ends all that it runs if it says too much.
const OF_COMMAND: usize = 2 * MOST_KEPT as usize / PIECE;
// With room for many short ones after each other.
const _: () = assert!(MESSAGES as usize > 10 * MOST_AT_ONCE * OF_COMMAND);
/// How long a host gets no commands after two machines used its identity.
const DOUBT: Duration = Duration::from_secs(3600);
/// How long to wait for the other side to say that it saw the end.
const GOODBYE: Duration = Duration::from_secs(5);
/// How often to look whether a host was removed by another process.
const LOOK: Duration = Duration::from_secs(1);

/// The times of an open connection. Tests have shorter ones.
#[derive(Clone, Copy)]
pub(crate) struct Pace {
    pub ping: Duration,
    pub silence: Duration,
    /// How often to look the host up again, which also notes that it is there.
    pub check: Duration,
    /// How long one connection lasts, so that TLS looks at the certificates now and then.
    pub longest: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            ping: PING,
            silence: SILENCE,
            check: HELLO,
            longest: Duration::from_secs(86400),
        }
    }
}

/// The hosts that are connected, by ID. One connection each.
#[derive(Default)]
pub struct Online {
    hosts: Mutex<HashMap<String, Entry>>,
    next: AtomicU64,
    /// Hosts of which two machines used the identity, and when that was seen last.
    doubted: Mutex<HashMap<String, Instant>>,
    /// Called when there may be a command to send, or one to stop.
    pub news: Notify,
}

/// What a connection has to pass on to its host.
pub(crate) enum Errand {
    /// This was let out by [`crate::db::Db::let_out`], and by nothing else.
    Run(Arc<Order>),
    Stop(Id),
}

struct Entry {
    number: u64,
    /// The hash of the key in its certificate.
    key: String,
    /// Dropped to end the connection, as the host has no access any more. Used if another one took its place.
    replaced: oneshot::Sender<()>,
    errands: mpsc::UnboundedSender<Errand>,
    /// Whether it was asked about the commands of before, so that new ones may follow.
    ready: bool,
}

/// The place of one connection, until it is dropped.
struct Seat {
    online: Arc<Online>,
    id: String,
    number: u64,
    ended: oneshot::Receiver<()>,
    errands: mpsc::UnboundedReceiver<Errand>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut hosts = lock(&self.online.hosts);
        // Not that of the connection that replaced this one.
        if hosts.get(&self.id).is_some_and(|e| e.number == self.number) {
            hosts.remove(&self.id);
        }
    }
}

impl Online {
    fn enter(self: &Arc<Self>, id: &str, key: &str) -> Seat {
        let (replaced, ended) = oneshot::channel();
        // At most as many as there can be commands.
        let (sender, errands) = mpsc::unbounded_channel();
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let entry = Entry {
            number,
            key: key.into(),
            replaced,
            errands: sender,
            ready: false,
        };
        if let Some(old) = lock(&self.hosts).insert(id.into(), entry) {
            let _ = old.replaced.send(());
        }
        Seat {
            online: self.clone(),
            id: id.into(),
            number,
            ended,
            errands,
        }
    }

    /// Whether this is still the connection of the host. One that was replaced, or whose host was removed, counts for nothing.
    pub(crate) fn is_current(&self, id: &str, number: u64) -> bool {
        lock(&self.hosts)
            .get(id)
            .is_some_and(|entry| entry.number == number)
    }

    /// From now on, it can get commands.
    fn ready(&self, id: &str, number: u64) {
        if let Some(entry) = lock(&self.hosts).get_mut(id)
            && entry.number == number
        {
            entry.ready = true;
        }
        self.news.notify_one();
    }

    fn doubt(&self, id: &str) {
        let mut doubted = lock(&self.doubted);
        doubted.retain(|_, since| since.elapsed() < DOUBT);
        doubted.insert(id.into(), Instant::now());
    }

    /// The IDs of the hosts that can get commands now, and of those that cannot, as two machines use them.
    pub(crate) fn for_commands(&self) -> (Vec<String>, Vec<String>) {
        let ready: Vec<String> = {
            let hosts = lock(&self.hosts);
            let ready = hosts.iter().filter(|(_, entry)| entry.ready);
            ready.map(|(id, _)| id.clone()).collect()
        };
        let doubted = lock(&self.doubted);
        let is_good = |id: &String| (doubted.get(id)).is_none_or(|since| since.elapsed() >= DOUBT);
        ready.into_iter().partition(is_good)
    }

    /// Give this to the connection of a host. If there is none any more, it is lost: what was let out is never let out again.
    pub(crate) fn pass(&self, id: &str, errand: Errand) {
        if let Some(entry) = lock(&self.hosts).get(id) {
            let _ = entry.errands.send(errand);
        }
    }

    /// End the connection of a host if it was made with another key than this one, which has just been used.
    pub fn only(&self, id: &str, key: &str) {
        let mut hosts = lock(&self.hosts);
        if hosts.get(id).is_some_and(|entry| entry.key != key) {
            hosts.remove(id);
        }
    }

    /// End the connections of all others. `keys` has the hashes that count for each host.
    fn keep(&self, keys: &HashMap<String, Vec<String>>) {
        lock(&self.hosts)
            .retain(|id, entry| keys.get(id).is_some_and(|keys| keys.contains(&entry.key)));
    }

    pub fn is_online(&self, id: &str) -> bool {
        lock(&self.hosts).contains_key(id)
    }

    /// The IDs of all that are connected.
    pub fn ids(&self) -> Vec<String> {
        lock(&self.hosts).keys().cloned().collect()
    }
}

enum End {
    /// The other side ended it, or is not there any more.
    Gone,
    /// The host is not in the list, or its key no longer counts.
    Removed,
    Replaced,
    /// The host lost its access while something was on its way to it, of which nothing more may be sent. Not even a goodbye, as the rest
    /// would go with that.
    Cut,
    TooMuch,
    /// It is a day old, or the host could not be looked up.
    Again,
}

/// How the seat ended.
fn ended(how: Result<(), oneshot::error::RecvError>) -> End {
    match how {
        Ok(()) => End::Replaced,
        Err(_) => End::Removed,
    }
}

/// Send a message, for as long as the host has this seat. It may take a while if the host does not read.
async fn send(socket: &mut WebSocket, seat: &mut Seat, message: Message) -> Result<(), End> {
    tokio::select! {
        biased;
        _ = &mut seat.ended => Err(End::Cut),
        sent = timeout(PATIENCE, socket.send(message)) => match sent {
            Ok(Ok(())) => Ok(()),
            _ => Err(End::Gone),
        },
    }
}

async fn tell(socket: &mut WebSocket, seat: &mut Seat, message: &ToHost) -> Result<(), End> {
    let text = serde_json::to_string(message).map_err(|_| End::Again)?;
    send(socket, seat, Message::text(text)).await
}

/// Pass on what was let out, if it still may go.
async fn run_errand(
    app: &Shared,
    socket: &mut WebSocket,
    seat: &mut Seat,
    errand: Errand,
) -> Result<(), End> {
    let message = match errand {
        Errand::Stop(id) => ToHost::Stop { id },
        Errand::Run(order) => {
            let (shared, host, id) = (app.clone(), seat.id.clone(), order.id.clone());
            // It may have waited here behind others.
            let may_go = work(move || shared.db.may_go(&host, &id)).await;
            if !may_go.map_err(|_| End::Again)? || !app.online.is_current(&seat.id, seat.number) {
                return Ok(());
            }
            ToHost::Run(Order::clone(&order))
        }
    };
    tell(socket, seat, &message).await
}

/// Ask about the commands that the host was sent before, and then let it have new ones.
async fn ask_about_commands(
    app: &Shared,
    socket: &mut WebSocket,
    seat: &mut Seat,
) -> Result<(), End> {
    let (shared, host) = (app.clone(), seat.id.clone());
    // No new one can be let out to this connection before it is ready. So each of these was sent over an earlier one, or never.
    let messages = work(move || shared.db.unanswered(&host)).await;
    for message in messages.map_err(|_| End::Again)? {
        tell(socket, seat, &message).await?;
    }
    app.online.ready(&seat.id, seat.number);
    Ok(())
}

/// Use what a host says, and answer.
async fn hear(
    app: &Shared,
    socket: &mut WebSocket,
    seat: &mut Seat,
    message: FromHost,
) -> Result<(), End> {
    let answer = tokio::select! {
        biased;
        how = &mut seat.ended => return Err(ended(how)),
        answer = commands::hear(app.clone(), seat.id.clone(), seat.number, message) => answer,
    };
    match answer.map_err(|_| End::Again)? {
        Some(answer) => tell(socket, seat, &answer).await,
        None => Ok(()),
    }
}

fn random(most: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_u128() % 1000;
    most * random as u32 / 1000
}

/// Keep a connection for as long as the host may have one.
pub(crate) async fn hold(
    app: Shared,
    mut socket: WebSocket,
    id: String,
    key: String,
    name: String,
) {
    let pace = app.pace;
    let check = async || {
        let (app, id, key) = (app.clone(), id.clone(), key.clone());
        work(move || app.db.enter(&id, &key)).await
    };
    let mut seat = app.online.enter(&id, &key);
    let now = Instant::now();
    // Not all at the same moment after a restart.
    let mut ping = interval_at(now + random(pace.ping), pace.ping);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // The first one is at once: it may have been removed before it was in the list of those online.
    let mut look = interval(pace.check);
    look.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let until = now + pace.longest - random(pace.longest / 10);
    let mut heard = now;
    let (mut messages, mut since) = (0, now);
    let mut asked = false;
    let end = loop {
        let step = tokio::select! {
            // In this order: whoever lost the seat gets nothing more, and nothing of it counts.
            biased;
            how = &mut seat.ended => Err(ended(how)),
            _ = look.tick() => match check().await {
                Ok(Some(_)) if !asked => {
                    asked = true;
                    ask_about_commands(&app, &mut socket, &mut seat).await
                }
                Ok(Some(_)) => Ok(()),
                Ok(None) => Err(End::Removed),
                Err(_) => Err(End::Again),
            },
            _ = sleep_until(until) => Err(End::Again),
            _ = ping.tick() => {
                send(&mut socket, &mut seat, Message::Ping(Default::default())).await
            }
            Some(errand) = seat.errands.recv() => {
                run_errand(&app, &mut socket, &mut seat, errand).await
            }
            message = socket.recv() => {
                heard = Instant::now();
                if heard - since > Duration::from_secs(60) {
                    (messages, since) = (0, heard);
                }
                messages += 1;
                match message {
                    _ if messages > MESSAGES => Err(End::TooMuch),
                    None | Some(Err(_) | Ok(Message::Close(_))) => Err(End::Gone),
                    Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                        Ok(message) => hear(&app, &mut socket, &mut seat, message).await,
                        // Something that this version does not know.
                        Err(_) => Ok(()),
                    },
                    Some(Ok(_)) => Ok(()),
                }
            }
            _ = sleep_until(heard + pace.silence) => Err(End::Gone),
        };
        if let Err(end) = step {
            break end;
        }
    };
    drop(seat);
    let (code, reason) = match end {
        End::Gone => {
            // When it was there last.
            let _ = check().await;
            return;
        }
        End::Cut => return,
        End::Removed => (closed::REMOVED, "this server does not know this host"),
        End::Replaced => (closed::REPLACED, "another connection took its place"),
        End::TooMuch => (closed::TOO_MUCH, "too many messages"),
        End::Again => (closed::AGAIN, "connect again"),
    };
    if goodbye(&mut socket, code, reason).await && matches!(end, End::Replaced) {
        // The one that was replaced is still there, so this was not a connection that broke.
        app.online.doubt(&id);
        let (shared, by) = (
            app.clone(),
            By {
                who: name.clone(),
                way: "agent".into(),
            },
        );
        let detail = "two machines use it, so one of them has a copied disk";
        let noted = work(move || shared.db.happened(&by, SHARED_IDENTITY, "", detail)).await;
        // It is said below in any case.
        drop(noted);
        complain!(
            "{} two machines use the identity of {name}, so one of them has a copied disk; delete \
             /var/lib/caravel/state/identity.json there, and let it join again",
            output::warning()
        );
    }
}

/// End a connection. Returns whether the other side answered.
async fn goodbye(socket: &mut WebSocket, code: u16, reason: &'static str) -> bool {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    let answered = async {
        if socket.send(Message::Close(Some(frame))).await.is_err() {
            return false;
        }
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, Message::Close(_)) {
                return true;
            }
        }
        false
    };
    timeout(GOODBYE, answered).await.unwrap_or(false)
}

/// Cut off hosts that another process removed, such as `caravel-server hosts remove`.
pub(crate) async fn watch(app: Shared) {
    let mut last = None;
    loop {
        sleep(LOOK).await;
        let shared = app.clone();
        let keys = work(move || {
            let version = shared.db.version_elsewhere()?;
            let keys = (last != Some(version)).then(|| shared.db.keys());
            Ok((version, keys.transpose()?))
        });
        // This says itself what went wrong.
        if let Ok((version, keys)) = keys.await {
            last = Some(version);
            if let Some(keys) = keys {
                app.online.keep(&keys);
            }
        }
    }
}

/// Fill in which hosts are online. `ids` is `None` if that is not known.
pub fn mark(hosts: &mut [Host], ids: Option<Vec<String>>) {
    let ids: Option<HashSet<String>> = ids.map(|ids| ids.into_iter().collect());
    for host in hosts {
        host.online = ids.as_ref().map(|ids| ids.contains(&host.id));
    }
}

/// When a host was there last, such as `online` or `3 min ago`.
pub fn seen(host: &Host) -> String {
    match host.online {
        Some(true) => "online".into(),
        _ => ago(host.seen_at),
    }
}

// --- for the command line ----------------------------------------------------

fn socket(state_dir: &Path) -> PathBuf {
    state_dir.join("service.sock")
}

/// Tell `caravel-server` on this machine who is online. Only the user of the server and root get an answer.
pub fn serve(state_dir: &Path, online: Arc<Online>) -> Result<()> {
    let path = socket(state_dir);
    // That of a server that has ended. This one has the port, so there is no other.
    match fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e).context("replacing the socket"),
        _ => {}
    }
    let listener =
        UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    let places = Arc::new(Semaphore::new(16));
    tokio::spawn(async move {
        loop {
            let Ok(place) = places.clone().acquire_owned().await else {
                return;
            };
            let Ok((stream, _)) = listener.accept().await else {
                sleep(Duration::from_millis(200)).await;
                continue;
            };
            let online = online.clone();
            tokio::spawn(async move {
                let _ = timeout(GOODBYE, answer(stream, &online)).await;
                drop(place);
            });
        }
    });
    Ok(())
}

async fn answer(mut stream: UnixStream, online: &Online) -> Result<()> {
    let user = stream.peer_cred()?.uid();
    if user != 0 && user != Uid::effective().as_raw() {
        bail!("another user");
    }
    let mut asked = vec![];
    (&mut stream).take(64).read_to_end(&mut asked).await?;
    match asked.as_slice() {
        b"online" => {
            let ids = serde_json::to_vec(&online.ids())?;
            stream.write_all(&ids).await?;
        }
        // What to do is in the database, and never in here.
        b"look" => online.news.notify_one(),
        _ => {}
    }
    Ok(())
}

fn say_to(state_dir: &Path, what: &[u8]) -> Result<Vec<u8>> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket(state_dir))?;
    stream.set_read_timeout(Some(GOODBYE))?;
    stream.set_write_timeout(Some(GOODBYE))?;
    stream.write_all(what)?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut answer = vec![];
    stream.read_to_end(&mut answer)?;
    Ok(answer)
}

/// The IDs of the hosts that are online, or `None` if the service does not run.
pub fn ask(state_dir: &Path) -> Option<Vec<String>> {
    let answer = say_to(state_dir, b"online").ok()?;
    serde_json::from_slice(&answer).ok()
}

/// Have the service look for commands in the database now. It does that by itself too, a moment later.
pub fn tell_of_news(state_dir: &Path) {
    let _ = say_to(state_dir, b"look");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_connection_takes_the_place_of_the_old_one() {
        let online = Arc::new(Online::default());
        let mut old = online.enter("a", "key");
        assert!(old.ended.try_recv().is_err());
        let mut new = online.enter("a", "key");
        assert_eq!(old.ended.try_recv(), Ok(()));
        drop(old);
        assert_eq!(online.ids(), ["a"], "that of the new one stays");
        assert_eq!(
            new.ended.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        );
        drop(new);
        assert!(online.ids().is_empty());
    }

    #[test]
    fn whoever_has_no_access_is_cut_off() {
        let online = Arc::new(Online::default());
        let closed = Err(oneshot::error::TryRecvError::Closed);
        let open = Err(oneshot::error::TryRecvError::Empty);
        let mut seats = ["a", "b", "c"].map(|id| online.enter(id, "key"));
        let keys = |id: &str, keys: &[&str]| {
            let keys = keys.iter().map(|key| key.to_string()).collect();
            (id.to_string(), keys)
        };
        // `b` has another key now, and `c` is gone.
        online.keep(&[keys("a", &["old", "key"]), keys("b", &["new"])].into());
        assert_eq!(seats[0].ended.try_recv(), open);
        assert_eq!(seats[1].ended.try_recv(), closed);
        assert_eq!(seats[2].ended.try_recv(), closed);
        assert_eq!(online.ids(), ["a"]);
        online.only("a", "key");
        assert_eq!(seats[0].ended.try_recv(), open);
        online.only("a", "new");
        assert_eq!(seats[0].ended.try_recv(), closed);
    }

    /// A server with these times, and a function that connects to it as a host.
    fn quick(pace: Pace) -> (tempfile::TempDir, impl Fn() -> Client) {
        use crate::ca::{Ca, Request as Signing};
        use crate::db::{Answer, Db, Request};
        use caravel_protocol::messages::new_key;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject as _};
        output::silence();
        let dir = tempfile::TempDir::new().unwrap();
        let state = dir.path().join("data");
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let file = dir.path().join("server.toml");
        let text = format!(
            "names = [\"localhost\"]\nport = {port}\naddress = \"127.0.0.1\"\nstate_dir = {state:?}\n\
             [web]\nenabled = false\n"
        );
        fs::write(&file, text).unwrap();
        crate::setup::init(&file, &["localhost".into()]).unwrap();
        let settings = crate::settings::Settings::read(&file).unwrap();
        let ca = Ca::read(&state).unwrap();
        let key = new_key().unwrap();
        let request = rcgen::CertificateParams::default();
        let request = request.serialize_request(&key).unwrap().pem().unwrap();
        let request = Signing::read(&request).unwrap();
        let answer = Db::open(&settings.database(), false)
            .unwrap()
            .ask(&Request {
                name: "web1",
                key: &request.key_hash(),
                address: "a",
                trusted: true,
            });
        let Answer::Joined { id, .. } = answer.unwrap() else {
            panic!("it did not join");
        };
        let certificate = ca.sign_host(&request, &id).unwrap();
        let ca = fs::read(state.join("ca.pem")).unwrap();
        tokio::spawn(crate::http::forever(settings, pace));
        let connect = move || {
            let mut roots = rustls::RootCertStore::empty();
            roots
                .add(CertificateDer::from_pem_slice(&ca).unwrap())
                .unwrap();
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap()
                .with_root_certificates(roots)
                .with_client_auth_cert(
                    vec![CertificateDer::from_pem_slice(certificate.as_bytes()).unwrap()],
                    PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).unwrap(),
                )
                .unwrap();
            let name = ServerName::try_from("localhost").unwrap();
            let tls = rustls::ClientConnection::new(Arc::new(config), name).unwrap();
            let tcp = (0..100).find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                std::net::TcpStream::connect(("127.0.0.1", port)).ok()
            });
            let stream = rustls::StreamOwned::new(tls, tcp.unwrap());
            let address = format!("wss://localhost:{port}/v1/connect");
            tungstenite::client(address, stream).unwrap().0
        };
        (dir, connect)
    }

    type Client =
        tungstenite::WebSocket<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>>;

    fn is_online(dir: &tempfile::TempDir) -> bool {
        ask(&dir.path().join("data")).unwrap().len() == 1
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_host_that_no_longer_answers_is_offline() {
        let (dir, connect) = quick(Pace {
            ping: Duration::from_millis(200),
            silence: Duration::from_secs(1),
            ..Pace::default()
        });
        let test = move || {
            let mut client = connect();
            // It answers while it reads.
            let start = std::time::Instant::now();
            let mut pings = 0;
            while start.elapsed() < Duration::from_secs(2) {
                pings += usize::from(client.read().unwrap().is_ping());
            }
            assert!(pings > 5, "{pings}");
            assert!(is_online(&dir));
            // The connection stays, and nobody is there.
            std::thread::sleep(Duration::from_secs(2));
            assert!(!is_online(&dir));
        };
        tokio::task::spawn_blocking(test).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn no_connection_lasts_for_ever() {
        let (_dir, connect) = quick(Pace {
            longest: Duration::from_secs(1),
            ..Pace::default()
        });
        let test = move || {
            let mut client = connect();
            let start = std::time::Instant::now();
            let frame = loop {
                match client.read().unwrap() {
                    tungstenite::Message::Close(frame) => break frame.unwrap(),
                    message => assert!(message.is_ping(), "{message}"),
                }
            };
            assert_eq!(u16::from(frame.code), closed::AGAIN);
            assert!(start.elapsed() < Duration::from_secs(5));
        };
        tokio::task::spawn_blocking(test).await.unwrap();
    }
}
