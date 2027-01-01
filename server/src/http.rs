//! The port that hosts connect to.

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::unix::net::UnixDatagram;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::task::{Context as Task, Poll};
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::body::{Body, Bytes, HttpBody, to_bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use caravel_protocol::commands::MOST_FOR_ORDER;
use caravel_protocol::messages::{
    FactsOfHost, FactsOfHosts, IDLE, Join, MOST_FOR_JOINING, MOST_FOR_MESSAGE, MOST_FOR_REPORT,
    Problem, Renew, Renewed, Start, TRANSFER, WantedFacts, fits, refused,
};
use caravel_protocol::output;
use caravel_protocol::{complain, say};
use flate2::Compression;
use flate2::write::GzEncoder;
use hyper::body::{Frame, SizeHint};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsAcceptor;

use crate::accounts;
use crate::ca::{self, Ca};
use crate::commands::{self, Commands};
use crate::db::{By, Db, READ_FACTS, START, WRONG_TOKEN};
use crate::installing::{self, Installing};
use crate::joining::{Joining, No, Outcome};
use crate::limits::{Rate, Slot, Slots, owner};
use crate::modules::serve::{self, Modules};
use crate::modules::store::Store;
use crate::online::{self, Online, Pace};
use crate::reports;
use crate::rights::{Action, Rights};
use crate::settings::Settings;
use crate::web;

/// For the TLS handshake, and for the head of each request. As that also ends idle connections, hosts count on it.
pub(crate) const PATIENCE: Duration = IDLE;
/// For the body of a request.
const BODY: Duration = Duration::from_secs(30);
/// For everything that someone without a certificate does on one connection.
const STRANGER: Duration = Duration::from_secs(60);
/// Requests of one host in a minute. After a long time off, it sends 100 reports.
const REQUESTS: u32 = 600;
/// The same, with one access token.
const REQUESTS_WITH_TOKEN: u32 = 300;
/// What is still read of a request that was refused, and for how long.
const REST: u64 = 1024 * 1024;
const REST_TIME: Duration = Duration::from_secs(5);
/// Tokens that do not work, for each address and minute.
const WRONG_TOKENS: u32 = 20;
/// An answer with facts ends with the host that goes past this.
const FACTS_AT_ONCE: usize = 2 * 1024 * 1024;
const DAY: Duration = Duration::from_secs(86400);
const HOUR: Duration = Duration::from_secs(3600);

pub(crate) struct App {
    pub db: Db,
    pub modules: Modules,
    pub installing: Installing,
    ca: Ca,
    joining: Joining,
    /// What hosts that have joined ask for.
    requests: Rate<String>,
    /// Reports that are being received: for each host, and in all.
    receiving: Arc<Slots<String>>,
    /// Those being unpacked and stored, which takes memory.
    storing: Arc<Semaphore>,
    wrong_tokens: Rate<IpAddr>,
    token_requests: Rate<String>,
    /// Answers with facts, which take memory.
    reading: Arc<Semaphore>,
    pub online: Arc<Online>,
    pub pace: Pace,
    pub commands: Commands,
}

pub(crate) type Shared = Arc<App>;

/// Who is at the other end of a connection.
#[derive(Clone)]
pub(crate) struct Peer {
    address: IpAddr,
    /// The ID and the hash of the key in its certificate, if it has one.
    certificate: Option<(String, String)>,
    /// Whether the connection may last as long as a module takes.
    longer: Arc<AtomicBool>,
    /// The place that a host takes, for as long as anything has the connection.
    place: Option<Slot<String>>,
}

impl Peer {
    pub fn address(&self) -> IpAddr {
        self.address
    }

    /// Whether it showed the certificate of a host.
    pub fn is_known(&self) -> bool {
        self.certificate.is_some()
    }

    /// Only for someone who has a place for sending or getting something large.
    pub fn may_take_longer(&self) {
        self.longer.store(true, Ordering::Relaxed);
    }
}

/// Whoever may ask for a module: a host that has joined, or someone with a token.
#[derive(Clone)]
pub(crate) struct Who {
    /// The hash of the token, if it is one.
    pub token: Option<String>,
    /// For the log.
    pub name: String,
    /// Apart from all others, for limits.
    pub key: String,
    pub rights: Rights,
}

/// A host that has joined, and was not removed.
#[derive(Clone)]
pub(crate) struct Host {
    number: i64,
    id: String,
    name: String,
}

impl Host {
    /// Its ID and its name.
    pub fn names(self) -> (String, String) {
        (self.id, self.name)
    }
}

/// An answer that is not a success.
pub(crate) struct Failure(pub StatusCode, pub String);

// Hosts act on these.
const _: () = assert!(StatusCode::FORBIDDEN.as_u16() == refused::REMOVED);
const _: () = assert!(StatusCode::BAD_REQUEST.as_u16() == refused::WRONG);
const _: () = assert!(StatusCode::PAYLOAD_TOO_LARGE.as_u16() == refused::TOO_LARGE);
const _: () = assert!(StatusCode::TOO_MANY_REQUESTS.as_u16() == refused::TOO_MANY);
const _: () = assert!(StatusCode::SERVICE_UNAVAILABLE.as_u16() == refused::BUSY);

impl Failure {
    fn new(status: StatusCode, why: &str) -> Self {
        Self(status, why.into())
    }

    pub(crate) fn busy() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "the server is busy")
    }

    pub(crate) fn too_many() -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "too many requests")
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(Problem { error: self.1 })).into_response()
    }
}

/// Something is wrong here, and strangers need not know what.
impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        complain!(
            "{} {}",
            output::error(),
            output::plain(&format!("{e:#}"), 1000)
        );
        let why = "the server has a problem; its log says more";
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, why)
    }
}

/// Work that waits for the disk, or for the processor.
pub(crate) async fn work<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let done = spawn_blocking(work).await;
    Ok(done.map_err(|e| anyhow::anyhow!("{e}")).and_then(|r| r)?)
}

/// The same, in a place of those that limit such work. The work has the place, and not the request: if whoever asked hangs up, the
/// request ends at once, and the work goes on.
pub(crate) async fn work_in<P: Send + 'static, T: Send + 'static>(
    place: P,
    job: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T, Failure> {
    work(move || {
        let _place = place;
        job()
    })
    .await
}

/// A place for [`work_in`].
pub(crate) async fn place(places: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, Failure> {
    let place = places.clone().acquire_owned().await;
    place.map_err(|_| Failure::busy())
}

pub(crate) async fn body(body: Body, most: usize) -> Result<Bytes, Failure> {
    match timeout(BODY, to_bytes(body, most)).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(_)) => Err(Failure::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "this is too large",
        )),
        Err(_) => Err(Failure::new(
            StatusCode::REQUEST_TIMEOUT,
            "this took too long",
        )),
    }
}

pub(crate) async fn json<T: DeserializeOwned>(from: Body) -> Result<T, Failure> {
    let bytes = body(from, MOST_FOR_JOINING).await?;
    let wrong = |_| Failure::new(StatusCode::BAD_REQUEST, "this is not a valid request");
    serde_json::from_slice(&bytes).map_err(wrong)
}

/// A body that is still there after whoever was to read it gave up.
#[derive(Clone)]
struct Kept(Arc<Mutex<Body>>);

impl HttpBody for Kept {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        task: &mut Task<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let mut body = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Pin::new(&mut *body).poll_frame(task)
    }

    fn is_end_stream(&self) -> bool {
        let body = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let body = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        body.size_hint()
    }
}

impl Kept {
    /// Read what is left, and keep nothing of it.
    async fn finish(mut self) {
        let mut left = REST;
        while let Some(Ok(frame)) =
            std::future::poll_fn(|task| Pin::new(&mut self).poll_frame(task)).await
        {
            let size = frame.data_ref().map_or(0, |data| data.len() as u64);
            match left.checked_sub(size) {
                Some(rest) => left = rest,
                None => return,
            }
        }
    }
}

/// Let whoever is refused finish sending, within limits. Many clients only read the answer after that, and if the
/// connection is closed before, they see that it broke, and not why they were refused.
pub(crate) async fn hear_out(request: Request, next: Next) -> Response {
    let (head, body) = request.into_parts();
    // Such a client waits for our word before it sends a body.
    let asks_first = head.headers.contains_key(header::EXPECT);
    let kept = Kept(Arc::new(Mutex::new(body)));
    let body = Body::new(kept.clone());
    let answer = next.run(Request::from_parts(head, body)).await;
    let refused = answer.status().is_client_error() || answer.status().is_server_error();
    if refused && !asks_first && kept.size_hint().lower() <= REST {
        let _ = timeout(REST_TIME, kept.finish()).await;
    }
    answer
}

// --- for everyone ----------------------------------------------------------

/// Nobody gets to try without end.
async fn gate(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    if app.joining.is_blocked(peer.address) {
        let why = "too many tries from this address; try again in a minute";
        return Err(Failure::new(StatusCode::TOO_MANY_REQUESTS, why));
    }
    Ok(next.run(request).await)
}

async fn start(State(app): State<Shared>, from: Body) -> Result<Response, Failure> {
    let Start { nonce } = json(from).await?;
    match work(move || app.joining.start(&app.ca, &nonce)).await? {
        Some(started) => Ok(Json(started).into_response()),
        None => Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "this is not a valid request",
        )),
    }
}

async fn join(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    from: Body,
) -> Result<Response, Failure> {
    let request: Join = json(from).await?;
    let join = move || app.joining.join(&app.ca, &app.db, peer.address, &request);
    match work(join).await? {
        Outcome::Yes(joined) => Ok(Json(joined).into_response()),
        Outcome::No(No(status, why)) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::FORBIDDEN);
            Err(Failure::new(status, why))
        }
    }
}

// --- for hosts that have joined --------------------------------------------

/// Everything else goes through here: TLS has checked that the certificate is ours, and this looks up
/// the host in the list at every request, so that one that was removed is out at once.
async fn enter(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    mut request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let host = host_of(&app, peer).await?;
    request.extensions_mut().insert(host);
    Ok(next.run(request).await)
}

pub(crate) async fn host_of(app: &Shared, peer: Peer) -> Result<Host, Failure> {
    let Some((id, key)) = peer.certificate else {
        let why = "this needs the certificate of a host";
        return Err(Failure::new(StatusCode::UNAUTHORIZED, why));
    };
    app.requests.count(id.clone());
    if app.requests.is_over(&id) {
        return Err(Failure::too_many());
    }
    let (asked, used, shared) = (id.clone(), key.clone(), app.clone());
    let Some((number, name)) = work(move || shared.db.enter(&asked, &used)).await? else {
        // The host stops its commands: no other route for hosts answers with this.
        let why = "this server does not know this host";
        return Err(Failure::new(StatusCode::FORBIDDEN, why));
    };
    // Its first request with a new key ends what the old one could do.
    app.online.only(&id, &key);
    Ok(Host { number, id, name })
}

/// The host only says that it is there, which `enter` noted.
async fn hello() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// The connection that a host keeps open; see [`online`].
async fn connect(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    Extension(host): Extension<Host>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Failure> {
    let Some((id, key)) = peer.certificate else {
        let why = "this needs the certificate of a host";
        return Err(Failure::new(StatusCode::UNAUTHORIZED, why));
    };
    // The first is there for each host all the time. The third is a limit, and has to be more than the largest message, which would
    // end the connection.
    let upgrade = upgrade
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MOST_FOR_ORDER)
        .max_message_size(MOST_FOR_MESSAGE)
        .max_frame_size(MOST_FOR_MESSAGE);
    Ok(upgrade.on_upgrade(async move |socket| {
        let _place = peer.place;
        online::hold(app, socket, id, key, host.name).await;
    }))
}

async fn renew(
    State(app): State<Shared>,
    Extension(host): Extension<Host>,
    from: Body,
) -> Result<Json<Renewed>, Failure> {
    let Renew { request } = json(from).await?;
    let renewed = work(move || {
        let Ok(request) = ca::Request::read(&request) else {
            return Ok(None);
        };
        if !app.db.renew(host.number, &request.key_hash())? {
            return Ok(None);
        }
        say!("{} has a new certificate", host.name);
        app.ca.sign_host(&request, &host.id).map(Some)
    });
    match renewed.await? {
        Some(certificate) => Ok(Json(Renewed { certificate })),
        None => Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "this is not a valid request",
        )),
    }
}

async fn report(
    State(app): State<Shared>,
    Extension(host): Extension<Host>,
    from: Body,
) -> Result<StatusCode, Failure> {
    let Some(receiving) = app.receiving.take(host.id) else {
        return Err(Failure::busy());
    };
    let packed = body(from, MOST_FOR_REPORT).await?;
    let places = (receiving, place(&app.storing).await?);
    let shared = app.clone();
    let stored = work_in(places, move || match reports::read(&packed) {
        Ok(report) => shared.db.store(host.number, &report).map(|_| None),
        Err(e) => {
            let why = output::plain(&format!("{e:#}"), 200);
            complain!(
                "{} a report of {} is refused: {why}",
                output::warning(),
                host.name
            );
            Ok(Some(why))
        }
    });
    match stored.await? {
        None => Ok(StatusCode::NO_CONTENT),
        Some(why) => Err(Failure(StatusCode::BAD_REQUEST, why)),
    }
}

// --- for people and programs with an access token ---------------------------

/// Only a token counts here, and it is looked up at every request. A host does not get in, whatever it
/// sends: nothing here is about one host only.
async fn enter_with_token(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    mut request: Request,
    next: Next,
) -> Result<Response, Failure> {
    if peer.certificate.is_some() {
        let why = "this is not for hosts";
        return Err(Failure::new(StatusCode::FORBIDDEN, why));
    }
    let who = bearer(&app, &peer, request.headers()).await?;
    request.extensions_mut().insert(who);
    Ok(next.run(request).await)
}

/// For what hosts may do too. A connection with the certificate of a host is that host, and a token that it
/// sends counts for nothing.
async fn enter_with_either(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    mut request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let who = match peer.certificate {
        Some(_) => {
            let host = host_of(&app, peer).await?;
            Who {
                token: None,
                name: host.name,
                key: format!("host {}", host.id),
                rights: Rights::default(),
            }
        }
        None => bearer(&app, &peer, request.headers()).await?,
    };
    request.extensions_mut().insert(who);
    Ok(next.run(request).await)
}

/// Who does something with an access token, from the name in [`Who`].
pub(crate) fn by_token(name: &str, peer: &Peer) -> By {
    let (owner, token) = name.split_once('/').unwrap_or((name, ""));
    By {
        who: owner.into(),
        way: format!("access token {token}, from {}", peer.address()),
    }
}

/// Whose token this is, if it works.
async fn bearer(app: &Shared, peer: &Peer, headers: &HeaderMap) -> Result<Who, Failure> {
    let address = owner(peer.address);
    if app.wrong_tokens.is_over(&address) {
        return Err(Failure::too_many());
    }
    let secret = headers.get(header::AUTHORIZATION);
    let secret = secret.and_then(|v| v.to_str().ok()?.strip_prefix("Bearer "));
    let found = match secret
        .filter(|secret| accounts::is_secret(secret))
        .map(accounts::hash)
    {
        Some(hash) => {
            let (shared, asked) = (app.clone(), hash.clone());
            let found = work(move || shared.db.enter_with_token(&asked)).await?;
            // No name has a slash in it.
            found.map(|(owner, name, rights)| (hash, format!("{owner}/{name}"), rights))
        }
        None => None,
    };
    let Some((hash, name, rights)) = found else {
        app.wrong_tokens.count(address);
        if secret.is_some() {
            let (shared, from) = (app.clone(), peer.address);
            let by = By {
                who: "an unknown token".into(),
                way: format!("from {from}"),
            };
            work(move || shared.db.happened(&by, WRONG_TOKEN, "", "")).await?;
        }
        let why = "this access token does not work; it may have expired or been removed, or its owner has to sign in again";
        return Err(Failure::new(StatusCode::UNAUTHORIZED, why));
    };
    app.token_requests.count(name.clone());
    if app.token_requests.is_over(&name) {
        return Err(Failure::too_many());
    }
    Ok(Who {
        token: Some(hash),
        key: format!("token {name}"),
        name,
        rights,
    })
}

async fn facts(
    State(app): State<Shared>,
    Extension(Who { name, rights, .. }): Extension<Who>,
    Extension(peer): Extension<Peer>,
    from: Body,
) -> Result<Response, Failure> {
    if !rights.may_some(Action::ReadFacts) {
        let why = "this access token may not read facts";
        return Err(Failure::new(StatusCode::FORBIDDEN, why));
    }
    let WantedFacts { hosts, after } = json(from).await?;
    let by = by_token(&name, &peer);
    let place = place(&app.reading).await?;
    let shared = app.clone();
    let answer = work_in(place, move || {
        let wanted = |name: &str| {
            let is_asked = hosts.is_empty() || hosts.iter().any(|h| fits(h, name));
            is_asked && rights.may(Action::ReadFacts, name)
        };
        let is_first = after.is_none();
        let after = after.unwrap_or_default();
        let found = shared.db.facts_of(wanted, &after, FACTS_AT_ONCE)?;
        say!("{name} read the facts of {} hosts", found.hosts.len());
        // Once for all parts of an answer.
        if is_first {
            shared.db.happened(&by, READ_FACTS, "", "")?;
        }
        // The text as it is stored, without reading it.
        let hosts = found.hosts.into_iter().map(|host| {
            let facts = host.facts.map(RawValue::from_string).transpose()?;
            Ok(FactsOfHost {
                name: host.name,
                facts,
            })
        });
        let hosts = hosts.collect::<Result<_>>()?;
        let answer = FactsOfHosts::<Box<RawValue>> {
            hosts,
            more: found.more,
        };
        // Facts of many hosts are much the same.
        let mut packed = GzEncoder::new(vec![], Compression::fast());
        serde_json::to_writer(&mut packed, &answer)?;
        Ok(packed.finish()?)
    });
    let kind = [(header::CONTENT_TYPE, "application/gzip")];
    Ok((kind, answer.await?).into_response())
}

fn routes(app: &Shared) -> Router {
    let open = Router::new()
        .route("/v1/join/start", post(start))
        .route("/v1/join", post(join))
        .route_layer(middleware::from_fn_with_state(app.clone(), gate));
    let joined = Router::new()
        .route("/v1/connect", get(connect))
        .route("/v1/hello", post(hello))
        .route("/v1/renew", post(renew))
        .route("/v1/reports", post(report))
        .route_layer(middleware::from_fn_with_state(app.clone(), enter));
    let with_token = Router::new()
        .route("/v1/facts", post(facts))
        .route("/v1/commands/hosts", post(commands::hosts))
        .route("/v1/commands/run", post(commands::run))
        .route("/v1/commands/look", post(commands::look))
        .route("/v1/commands/list", post(commands::list))
        .route("/v1/commands/cancel", post(commands::cancel))
        .route("/v1/modules/offer", post(serve::offer))
        .route("/v1/modules/publish", post(serve::publish))
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            enter_with_token,
        ));
    let with_either = Router::new()
        .route("/v1/modules/find", post(serve::find))
        .route("/v1/modules/versions", post(serve::versions))
        .route("/v1/modules/get", post(serve::get))
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            enter_with_either,
        ));
    let installing = Router::new()
        .route("/install", get(installing::script))
        .route("/v1/releases/newest", get(installing::newest))
        .route("/v1/releases/{version}/{name}", get(installing::file))
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            installing::enter,
        ));
    open.merge(installing)
        .merge(joined)
        .merge(with_token)
        .merge(with_either)
        .layer(middleware::from_fn(hear_out))
        .with_state(app.clone())
}

// --- connections -----------------------------------------------------------

pub(crate) async fn listen(address: Option<IpAddr>, port: u16) -> Result<TcpListener> {
    let listener = match address {
        Some(address) => TcpListener::bind((address, port)).await,
        // Both IPv6 and IPv4, unless there is no IPv6 here.
        None => match TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).await {
            Err(e) if e.kind() != std::io::ErrorKind::AddrInUse => {
                TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
            }
            result => result,
        },
    };
    listener.with_context(|| format!("listening on port {port}"))
}

/// The places for connections. Those of strangers are apart, so that they cannot keep hosts out for
/// longer than a handshake.
struct Places {
    strangers: Arc<Slots<IpAddr>>,
    hosts: Arc<Slots<String>>,
}

async fn serve(
    tcp: TcpStream,
    from: SocketAddr,
    tls: TlsAcceptor,
    routes: Router,
    places: Arc<Places>,
) {
    let address = from.ip().to_canonical();
    let Some(stranger) = places.strangers.take(owner(address)) else {
        return;
    };
    // Someone who does not speak TLS, or has a certificate of another CA, is nobody's concern.
    let Ok(Ok(stream)) = timeout(PATIENCE, tls.accept(tcp)).await else {
        return;
    };
    let certificates = stream.get_ref().1.peer_certificates();
    let certificate = match certificates.and_then(|c| c.first()).map(ca::whose) {
        Some(Ok(certificate)) => Some(certificate),
        // Signed by our CA, and yet not one that we make.
        Some(Err(_)) => return,
        None => None,
    };
    let place = match &certificate {
        Some((id, _)) => match places.hosts.take(id.clone()) {
            Some(place) => Some(place),
            None => return,
        },
        None => None,
    };
    let known = certificate.is_some();
    let longer = Arc::new(AtomicBool::new(false));
    let routes = routes.layer(Extension(Peer {
        address,
        certificate,
        longer: longer.clone(),
        place,
    }));
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(PATIENCE)
        .max_buf_size(16 * 1024);
    let connection = http.serve_connection(TokioIo::new(stream), TowerToHyperService::new(routes));
    if known {
        drop(stranger);
        // Only a host can turn it into the open connection, which then goes on by itself.
        let _ = connection.with_upgrades().await;
    } else {
        let mut connection = std::pin::pin!(connection);
        let done = timeout(STRANGER, connection.as_mut()).await;
        if done.is_err() && longer.load(Ordering::Relaxed) {
            let _ = timeout(TRANSFER, connection).await;
        }
    }
}

/// Tell systemd that the server is ready.
fn ready() {
    if let Some(socket) = std::env::var_os("NOTIFY_SOCKET")
        && let Ok(from) = UnixDatagram::unbound()
    {
        let _ = from.send_to(b"READY=1", socket);
    }
}

/// Run the server until it is asked to stop. It may be stopped at any moment: what a host was not told
/// has arrived, it sends again.
pub fn run(settings: Settings) -> Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        use tokio::signal::unix::{SignalKind, signal};
        let (mut term, mut int) = (
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
        );
        tokio::select! {
            result = forever(settings, Pace::default()) => result.map(|never| match never {}),
            _ = term.recv() => Ok(()),
            _ = int.recv() => Ok(()),
        }
    })?;
    // Not for longer than it takes to store a report.
    runtime.shutdown_timeout(Duration::from_secs(5));
    say!("stopped");
    Ok(())
}

pub(crate) async fn forever(settings: Settings, pace: Pace) -> Result<Infallible> {
    let ca = Ca::read(&settings.state_dir)?;
    let config = Arc::new(RwLock::new(Arc::new(ca.tls(&settings.names)?)));
    let app = Arc::new(App {
        db: Db::of(&settings)?,
        modules: Modules::new(Store::new(&settings)),
        installing: Installing::new(&settings, &ca),
        ca,
        joining: Joining::new(settings.psk())?,
        requests: Rate::new(REQUESTS),
        receiving: Slots::new(1, 32),
        storing: Arc::new(Semaphore::new(4)),
        wrong_tokens: Rate::new(WRONG_TOKENS),
        token_requests: Rate::new(REQUESTS_WITH_TOKEN),
        reading: Arc::new(Semaphore::new(4)),
        online: Arc::default(),
        pace,
        commands: Commands::new(&settings),
    });
    let routes = routes(&app);
    let places = Arc::new(Places {
        strangers: Slots::new(100, 2000),
        hosts: Slots::new(8, 50_000),
    });
    let listener = listen(settings.address, settings.port).await?;
    say!(
        "listening on {}, version {}",
        listener.local_addr()?,
        env!("CARGO_PKG_VERSION")
    );
    let by = By {
        who: "caravel-server".into(),
        way: "service".into(),
    };
    (app.db).happened(&by, START, env!("CARGO_PKG_VERSION"), "")?;
    if settings.web.enabled {
        let commands = installing::commands(&settings, &app.ca, &settings.names[0]);
        web::start(&settings, &app.ca, commands, app.online.clone()).await?;
    }
    if let Err(e) = online::serve(&settings.state_dir, app.online.clone()) {
        complain!(
            "{} `caravel-server hosts` cannot say who is online: {e:#}",
            output::warning()
        );
    }
    ready();
    tokio::spawn(online::watch(app.clone()));
    tokio::spawn(commands::send(app.clone()));
    tokio::spawn(certify(app.clone(), config.clone(), settings.names.clone()));
    tokio::spawn(clean(app.clone(), settings));
    tokio::spawn(clean_modules(app));
    loop {
        let (tcp, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(e) => {
                // Such as too many open files. Trying at once would only keep the processor busy.
                complain!("{} accepting a connection: {e}", output::warning());
                sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let _ = tcp.set_nodelay(true);
        let current = config.read().map(|config| config.clone());
        let Ok(current) = current else { continue };
        tokio::spawn(serve(
            tcp,
            from,
            current.into(),
            routes.clone(),
            places.clone(),
        ));
    }
}

/// Make a new certificate for the server every day, long before the last one ends.
async fn certify(app: Shared, config: Arc<RwLock<Arc<ServerConfig>>>, names: Vec<String>) {
    loop {
        sleep(DAY).await;
        match app.ca.tls(&names) {
            Ok(new) => {
                if let Ok(mut config) = config.write() {
                    *config = Arc::new(new);
                }
            }
            Err(e) => complain!("{} making a certificate: {e:#}", output::error()),
        }
    }
}

/// Remove what is too old, every hour.
async fn clean(app: Shared, settings: Settings) {
    let (unchanged, changes) = (settings.keep_unchanged, settings.keep_changes);
    let limits = settings.web.limits();
    loop {
        let app = app.clone();
        // This says itself what went wrong.
        let _ = work(move || {
            app.db.clean_output()?;
            app.db.clean(unchanged, changes, limits)
        })
        .await;
        sleep(HOUR).await;
    }
}

/// The same in the folder with the modules. Apart, as a dead mount can hold this up for ever.
async fn clean_modules(app: Shared) {
    loop {
        let app = app.clone();
        let done = spawn_blocking(move || app.modules.store().clean(&app.db)).await;
        if let Ok(Err(e)) = done {
            complain!(
                "{} modules: {}; hosts cannot get any until this is right",
                output::warning(),
                output::plain(&format!("{e:#}"), 1000)
            );
        }
        sleep(HOUR).await;
    }
}
