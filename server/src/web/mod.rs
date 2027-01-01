//! The web GUI, on a port of its own. What it has to hold out against is in
//! `docs/dev/SERVER_SECURITY.md`.
//!
//! Pages are made here, and all of them work without JavaScript. The scripts are for the menu, and for searching the hosts and the logbook. Every address is behind [`enter`], except those in
//! `open`.

mod about;
pub mod certificate;
mod commands;
mod find;
pub mod html;
pub mod oidc;
mod pages;
mod sessions;

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context as _, Result};
use aws_lc_rs::digest::{SHA256, digest};
use axum::Router;
use axum::extract::{Extension, Form, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use caravel_protocol::{complain, output, say};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use rustls::ServerConfig;
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{sleep, timeout};
use tokio_rustls::TlsAcceptor;

use self::about::About;
use crate::accounts::{self, hash, is_password, is_secret, protect, same, weakness};
use crate::ca::Ca;
use crate::db::{By, Db, FAILED_SIGN_IN, Kind, SignedIn, UPGRADE_SERVER};
use crate::http::{Failure, PATIENCE, body, listen, work, work_in};
use crate::installing::Commands;
use crate::limits::{Rate, Slots, owner};
use crate::modules::store::Store;
use crate::online::{self, Online};
use crate::releases;
use crate::rights::{Action, Rights};
use crate::settings::{Limits, Settings};
use crate::updating::{self, Here};
use crate::upgrading::Upgrades;
use html::Html;
use oidc::{Attempt, Provider};
use pages::Problem;
use sessions::Grants;

/// The largest form.
const MOST: usize = 8 * 1024;
/// Tries to sign in or to use a link, for each address and minute.
const TRIES: u32 = 10;
/// Tries for one name and minute, from wherever. More than one address may use, so that nobody can
/// keep an admin out from a single one.
const TRIES_FOR_NAME: u32 = 60;
/// Ways to the provider and back, for each address and minute. Nobody can guess anything there, and a whole office can have one
/// address.
const TRAVELS: u32 = 120;
/// How long one connection may last. Browsers make a new one without a word.
const LONGEST: Duration = Duration::from_secs(600);
const HOUR: Duration = Duration::from_secs(3600);

/// While somebody is with the provider of [web.oidc], who may take a while to find their phone.
const ATTEMPT: &str = "__Host-caravel-oidc";
const AWAY: &str = "; Max-Age=900";

/// The prefix makes browsers insist on `Secure`, on this very host, and on the whole of it.
const COOKIE: &str = "__Host-caravel";

/// Where a page goes that nobody used for a while.
const IDLE: &str = "/idle";
/// The same for a page with a form that somebody may have begun to fill in.
const IDLE_WITH_FORM: &str = "/idle/form";

struct App {
    about: About,
    /// A connection of its own, so that a large page does not keep the reports waiting.
    db: Db,
    tries: Rate<IpAddr>,
    tries_for_name: Rate<String>,
    travels: Rate<IpAddr>,
    /// Checking a password takes memory and time.
    passwords: Arc<Semaphore>,
    provider: Option<Provider>,
    /// Questions to the provider. It can be slow, and each takes a thread.
    questions: Arc<Semaphore>,
    /// The same about people who are signed in already.
    questions_again: Arc<Semaphore>,
    grants: Grants,
    /// When sessions end.
    limits: Limits,
    /// Installs Caravel on a host; see [`crate::installing::commands`].
    commands: Commands,
    online: Arc<Online>,
    /// `orchestration` in the settings.
    takes_commands: bool,
    /// For the packages that hosts get.
    store: Store,
    /// One look for updates at a time.
    looks: Arc<Semaphore>,
    /// Searches through all facts at a time.
    searches: Arc<Semaphore>,
    /// One at a time for each account, so that nobody has both.
    searches_of: Mutex<HashMap<String, Arc<Semaphore>>>,
}

type Shared = Arc<App>;

#[derive(Clone, Copy)]
struct Address(IpAddr);

/// Who is signed in.
#[derive(Clone)]
struct User {
    name: String,
    rights: Rights,
    /// Goes into every form, so that no other website can send one.
    form: String,
    /// Hash of what the browser has.
    session: String,
    address: IpAddr,
}

impl User {
    /// Whether they may do this to something. For now, a role has the same rights on everything.
    fn may(&self, action: Action) -> bool {
        self.rights.may_some(action)
    }

    fn by(&self) -> By {
        by(&self.name, self.address)
    }
}

/// Who it is that could not sign in. What they typed is not shown.
const UNKNOWN: &str = "an unknown name";

fn by(name: &str, address: IpAddr) -> By {
    By {
        who: name.into(),
        way: format!("web, from {address}"),
    }
}

fn page(html: Html) -> Response {
    let kind = [(header::CONTENT_TYPE, "text/html; charset=utf-8")];
    (kind, html.into_string()).into_response()
}

fn problem(status: StatusCode, title: &'static str, text: &str) -> Response {
    (status, page(pages::problem(&Problem { title, text }))).into_response()
}

/// Something is wrong here, which is in the log.
impl From<Failure> for Response {
    fn from(failure: Failure) -> Self {
        problem(failure.0, "That did not work", &failure.1)
    }
}

type Answer = Result<Response, Response>;

// --- for every request -----------------------------------------------------

/// Only scripts that are files of this server, which are those under `/fixed/`, and that of the menu, by its hash. So HTML that somebody
/// got into a page still cannot run anything. Nothing from elsewhere, nothing to elsewhere, and no other website around it.
static POLICY: LazyLock<HeaderValue> = LazyLock::new(|| {
    let hash = BASE64.encode(digest(&SHA256, pages::MENU.as_bytes()));
    let policy = format!(
        "default-src 'none'; script-src 'self' 'sha256-{hash}'; connect-src 'self'; style-src 'self'; img-src 'self'; \
         form-action 'self'; \
         base-uri 'none'; frame-ancestors 'none'"
    );
    let strict = HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'");
    HeaderValue::from_str(&policy).unwrap_or(strict)
});

/// The rules for browsers, on every answer, and what every form has to pass.
async fn guard(request: Request, next: Next) -> Response {
    let fixed = request.uri().path().starts_with("/fixed/");
    let mut answer = match *request.method() {
        Method::GET | Method::HEAD => next.run(request).await,
        // [`enter`] reads it, once it knows who sends it.
        Method::POST
            if is_from_here(request.headers()) && commands::is_large_form(request.uri().path()) =>
        {
            next.run(request).await
        }
        Method::POST if is_from_here(request.headers()) => {
            // All of it, within its time, so that nobody keeps a connection busy with a slow form.
            let (parts, form) = request.into_parts();
            match body(form, MOST).await {
                Ok(form) => next.run(Request::from_parts(parts, form.into())).await,
                Err(e) => e.into(),
            }
        }
        Method::POST => {
            let text = "This form did not come from this website.";
            problem(StatusCode::FORBIDDEN, "Refused", text)
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    };
    let headers = answer.headers_mut();
    let mut set = |name, value| headers.insert(name, HeaderValue::from_static(value));
    set(header::X_FRAME_OPTIONS, "DENY");
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Not `no-referrer`: with that, browsers do not say where a form comes from.
    set(header::REFERRER_POLICY, "same-origin");
    headers.insert(header::CONTENT_SECURITY_POLICY, POLICY.clone());
    let mut set = |name, value| headers.insert(name, HeaderValue::from_static(value));
    let cache = match fixed {
        true => "max-age=3600",
        // Neither the browser nor anything in between keeps what is in here.
        false => "no-store",
    };
    set(header::CACHE_CONTROL, cache);
    for (name, value) in [
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        (
            "permissions-policy",
            "camera=(), geolocation=(), microphone=()",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    answer
}

/// Whether a form comes from one of our own pages, as every browser says. This also holds before
/// anyone has signed in, when there is no session to compare with.
fn is_from_here(headers: &HeaderMap) -> bool {
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let (Some(origin), Some(host)) = (text(header::ORIGIN), text(header::HOST)) else {
        return false;
    };
    let site = headers.get("sec-fetch-site");
    origin.strip_prefix("https://") == Some(host) && site.is_none_or(|site| site == "same-origin")
}

/// What [`enter`] knows about the routes behind it.
#[derive(Clone)]
struct Door {
    app: Shared,
    /// Whether a request is a sign that somebody is there, which keeps their session from ending.
    is_use: bool,
}

/// On an answer, says that somebody may write something in a form of this page, or search in it, which the page itself does not know.
#[derive(Clone)]
struct WithForm;

/// Everything but signing in goes through here. The session is looked up at every request, so whoever
/// was removed is out at once.
async fn enter(
    State(Door { app, is_use }): State<Door>,
    Extension(Address(address)): Extension<Address>,
    mut request: Request,
    next: Next,
) -> Answer {
    let is_form = request.method() == Method::POST;
    // A page that loads itself again is no sign of a person either.
    let is_use = is_use && commands::is_click(request.uri());
    let ended = || match is_use {
        true => sign_in_first(is_form),
        // A page that went here by itself. The person sees why, when they come back.
        false => problem(StatusCode::FORBIDDEN, "Signed out", "You were signed out."),
    };
    let Some(cookie) = cookie(request.headers(), COOKIE) else {
        return Err(ended());
    };
    let session = hash(&cookie);
    let Some(found) = sessions::whose(&app, &session, address, is_use).await? else {
        return Err(ended());
    };
    let rights = found.role.rights();
    let form = hash(&format!("form {cookie}"));
    // Here, and not in what the forms do, so that none can forget it.
    if is_form {
        let (parts, old) = request.into_parts();
        let most = match commands::is_large_form(parts.uri.path()) {
            true => commands::largest_form(&rights, MOST),
            false => MOST,
        };
        let bytes = body(old, most).await?;
        let form_of = Form::<Token>::from_bytes(&bytes);
        if !form_of.is_some_and(|sent| same(&sent.token, &form)) {
            let text = "This form is out of date. Go back, reload the page and try again.";
            return Err(problem(StatusCode::FORBIDDEN, "Refused", text));
        }
        request = Request::from_parts(parts, bytes.into());
    }
    request.extensions_mut().insert(User {
        name: found.name,
        rights,
        form,
        session,
        address,
    });
    let mut answer = next.run(request).await;
    // What is on a page must not stay there when the session has ended, also if it is the answer to a form and has another one. A page that
    // loads itself again has said when.
    if (!is_form || answer.extensions().get::<WithForm>().is_some())
        && !answer.status().is_redirection()
        && !answer.headers().contains_key(header::REFRESH)
    {
        let to = match answer.extensions().get::<WithForm>() {
            Some(WithForm) => IDLE_WITH_FORM,
            None => IDLE,
        };
        // A moment later, so that it has surely ended if nobody used it.
        let refresh = format!("{}; url={to}", found.left.as_secs() + 2);
        if let Ok(refresh) = refresh.parse() {
            answer.headers_mut().insert(header::REFRESH, refresh);
        }
    }
    Ok(answer)
}

/// A page that was left open ends up here. The session goes on, as it is used elsewhere.
async fn idle() -> Response {
    page(pages::idle())
}

/// With this answer, a browser stays on the page that it has, so nothing gets lost that somebody wrote there.
async fn idle_with_form() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// The secret that is in every form of someone who is signed in.
#[derive(Deserialize)]
struct Token {
    token: String,
}

trait FromBytes<T> {
    fn from_bytes(bytes: &[u8]) -> Option<T>;
}

impl<T: serde::de::DeserializeOwned> FromBytes<T> for Form<T> {
    fn from_bytes(bytes: &[u8]) -> Option<T> {
        serde_urlencoded::from_bytes(bytes).ok()
    }
}

fn sign_in_first(is_form: bool) -> Response {
    match is_form {
        false => Redirect::to("/sign-in").into_response(),
        true => {
            let text = "You are no longer signed in, so nothing was done.";
            problem(StatusCode::FORBIDDEN, "Signed out", text)
        }
    }
}

/// Let only those through who may do this.
async fn needs(
    State(action): State<Action>,
    Extension(user): Extension<User>,
    request: Request,
    next: Next,
) -> Response {
    match user.may(action) {
        true => next.run(request).await,
        false => problem(StatusCode::FORBIDDEN, "Refused", "Only admins may do this."),
    }
}

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let all = headers.get_all(header::COOKIE);
    let mut pairs = all
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'));
    let value = pairs.find_map(|pair| pair.trim().strip_prefix(name)?.strip_prefix('='))?;
    is_secret(value).then(|| value.into())
}

fn set_cookie(value: &str, more: &str) -> [(header::HeaderName, String); 1] {
    let cookie = format!("{COOKIE}={value}; Path=/; Secure; HttpOnly; SameSite=Strict{more}");
    [(header::SET_COOKIE, cookie)]
}

// --- signing in ------------------------------------------------------------

#[derive(Deserialize)]
struct SignIn {
    name: String,
    password: String,
}

/// Count a try, and say no if there were too many.
fn count(app: &App, address: IpAddr, name: &str) -> Result<(), Response> {
    let (address, name) = (owner(address), name.to_string());
    let over = app.tries.is_over(&address) || app.tries_for_name.is_over(&name);
    if over {
        return Err(slow_down());
    }
    // Before the work, as many can be sent at once.
    app.tries.count(address);
    if !name.is_empty() {
        app.tries_for_name.count(name);
    }
    Ok(())
}

/// The same for the way to the provider and back.
fn count_travel(app: &App, address: IpAddr) -> Result<(), Response> {
    let address = owner(address);
    if app.travels.is_over(&address) {
        return Err(slow_down());
    }
    app.travels.count(address);
    Ok(())
}

fn slow_down() -> Response {
    let text = "Too many tries. Wait a minute, and try again.";
    problem(StatusCode::TOO_MANY_REQUESTS, "Slow down", text)
}

/// A place for [`work_in`], such as to check a password, or to ask the provider.
async fn place(places: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, Response> {
    match timeout(Duration::from_secs(10), places.clone().acquire_owned()).await {
        Ok(Ok(place)) => Ok(place),
        _ => Err(busy()),
    }
}

fn busy() -> Response {
    let text = "The server is busy. Try again in a moment.";
    problem(StatusCode::SERVICE_UNAVAILABLE, "Busy", text)
}

async fn sign_in_page(State(app): State<Shared>) -> Response {
    page(pages::sign_in(app.provider.as_ref(), None))
}

async fn sign_in(
    State(app): State<Shared>,
    Extension(Address(address)): Extension<Address>,
    Form(form): Form<SignIn>,
) -> Answer {
    // A name that nobody can have is treated as any other wrong one.
    let name = accounts::name(&form.name).unwrap_or_default();
    count(&app, address, &name)?;
    let place = place(&app.passwords).await?;
    let shared = app.clone();
    let session = work_in(place, move || {
        let stored = shared.db.password(&name)?;
        if !is_password(&form.password, stored.as_deref())? {
            // People type passwords in the wrong field, so an unknown name is not shown.
            let known = stored.is_some();
            let whom = if known { name.as_str() } else { UNKNOWN };
            say!("{address} could not sign in as {whom}");
            shared
                .db
                .happened(&by(whom, address), FAILED_SIGN_IN, "", "wrong password")?;
            return Ok(None);
        }
        let session = accounts::secret()?;
        let stored = stored.unwrap_or_default();
        let begun = shared
            .db
            .sign_in(&by(&name, address), &stored, &hash(&session))?;
        Ok(begun.then_some(session))
    });
    match session.await? {
        Some(session) => Ok((set_cookie(&session, ""), Redirect::to("/")).into_response()),
        None => {
            let wrong = "The name or the password is wrong.";
            let page = page(pages::sign_in(app.provider.as_ref(), Some(wrong)));
            Ok((StatusCode::FORBIDDEN, page).into_response())
        }
    }
}

/// Send someone to the provider. A link and not a form, as `form-action` in the policy also holds for where a form is
/// sent on to. It changes nothing here, so another website that links to it gains nothing.
async fn leave(
    State(app): State<Shared>,
    Extension(Address(address)): Extension<Address>,
) -> Answer {
    if app.provider.is_none() {
        return Err(Redirect::to("/sign-in").into_response());
    }
    count_travel(&app, address)?;
    let place = place(&app.questions).await?;
    let shared = app.clone();
    let asked = work_in(place, move || {
        let provider = shared.provider.as_ref().context("no provider")?;
        let attempt = Attempt::new()?;
        Ok(match provider.ask(&attempt) {
            Ok(to) => Some((attempt, to)),
            Err(e) => {
                complain!("{} {:#}", output::warning(), e.why());
                None
            }
        })
    });
    let Some((attempt, to)) = asked.await? else {
        return Err(no_provider());
    };
    // `Lax`, or the browser would not send it when the provider sends the person back.
    let cookie = format!("{ATTEMPT}={}; {LAX}{AWAY}", attempt.cookie());
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to(&to)).into_response())
}

const LAX: &str = "Path=/; Secure; HttpOnly; SameSite=Lax";

fn no_provider() -> Response {
    let text = "Signing in through the provider did not work. The log of the server says why.";
    problem(StatusCode::BAD_GATEWAY, "That did not work", text)
}

#[derive(Deserialize)]
struct Back {
    #[serde(default)]
    state: String,
    code: Option<String>,
    error: Option<String>,
}

/// Someone comes back from the provider, or says so. All of the address is from the browser.
async fn come_back(
    State(app): State<Shared>,
    Extension(Address(address)): Extension<Address>,
    headers: HeaderMap,
    Query(back): Query<Back>,
) -> Answer {
    count_travel(&app, address)?;
    let attempt = cookie(&headers, ATTEMPT).map(Attempt::from);
    let attempt = attempt.filter(|attempt| attempt.is_of(&back.state));
    let Some(attempt) = attempt else {
        let text = "This sign-in did not begin in this browser, or took too long. Try again.";
        return Err(problem(StatusCode::FORBIDDEN, "Not signed in", text));
    };
    let Some(code) = back.code else {
        let why = output::plain(&back.error.unwrap_or_default(), 100);
        say!("{address} could not sign in: the provider said no: {why}");
        let detail = format!("the provider said no: {why}");
        work(move || (app.db).happened(&by(UNKNOWN, address), FAILED_SIGN_IN, "", &detail)).await?;
        let text = "The provider did not let you sign in.";
        return Err(problem(StatusCode::FORBIDDEN, "Not signed in", text));
    };
    let place = place(&app.questions).await?;
    let shared = app.clone();
    let done = work_in(place, move || {
        let provider = shared.provider.as_ref().context("no provider")?;
        let (person, grant) = match provider.who(&attempt, &code) {
            Ok(found) => found,
            Err(e) => {
                let (warning, why) = (output::warning(), e.why());
                complain!("{warning} {address} could not sign in: {why:#}");
                let detail = output::plain(&format!("{why:#}"), 300);
                (shared.db).happened(&by(UNKNOWN, address), FAILED_SIGN_IN, "", &detail)?;
                return Ok(None);
            }
        };
        let session = accounts::secret()?;
        let way = by("", address).way;
        let done = (shared.db).sign_in_with(way, provider.issuer(), &person, &hash(&session))?;
        if done == SignedIn::Yes {
            shared.grants.add(hash(&session), grant);
        } else {
            let (name, subject) = (&person.name, output::plain(&person.subject, 255));
            let why = match done {
                SignedIn::NameTaken => "another account here has this name",
                _ => person.said.as_str(),
            };
            say!("{address} could not sign in as {name} ({subject}): {done:?}, {why}");
            (shared.db).happened(
                &by(name, address),
                FAILED_SIGN_IN,
                "",
                &output::plain(why, 300),
            )?;
        }
        Ok(Some((done, session)))
    });
    let text = match done.await? {
        Some((SignedIn::Yes, session)) => {
            // Not a redirect: the browser would still count it as coming from the provider, and leave the cookie out.
            let next = [(header::REFRESH, "0; url=/")];
            return Ok((set_cookie(&session, ""), next, page(pages::signed_in())).into_response());
        }
        Some((SignedIn::NoRole, _)) => {
            "The provider knows you, but nothing there says that you may use this. Ask your admin."
        }
        Some((SignedIn::NameTaken, _)) => {
            "Another account here has your name. An admin can remove it on the server, with \
             `caravel-server admins remove`."
        }
        None => return Err(no_provider()),
    };
    Err(problem(StatusCode::FORBIDDEN, "Not signed in", text))
}

async fn sign_out(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    app.grants.remove(&user.session);
    work(move || app.db.sign_out(&user.session, &user.by().way, "")).await?;
    Ok((set_cookie("", "; Max-Age=0"), Redirect::to("/sign-in")).into_response())
}

fn no_such_link() -> Response {
    let text = "This link was used already, or is too old. An admin can make a new one on the server, \
                with `caravel-server admins reset`.";
    problem(StatusCode::NOT_FOUND, "This link does not work", text)
}

/// Opening the link does not use it up, as mail programs and chats open links too.
async fn welcome_page(State(app): State<Shared>, Path(link): Path<String>) -> Answer {
    match work(move || app.db.whose_link(&hash(&link))).await? {
        Some(name) => Ok(page(pages::welcome(&name, None))),
        None => Err(no_such_link()),
    }
}

#[derive(Deserialize)]
struct NewPassword {
    password: String,
    again: String,
}

async fn welcome(
    State(app): State<Shared>,
    Extension(Address(address)): Extension<Address>,
    Path(link): Path<String>,
    Form(form): Form<NewPassword>,
) -> Answer {
    count(&app, address, "")?;
    let (link, shared) = (hash(&link), app.clone());
    let asked = link.clone();
    let name = work(move || shared.db.whose_link(&asked)).await?;
    let name = name.ok_or_else(no_such_link)?;
    let wrong = match form.password == form.again {
        true => weakness(&name, &form.password),
        false => Some("The two passwords are not the same.".into()),
    };
    if let Some(wrong) = wrong {
        return Ok(page(pages::welcome(&name, Some(&wrong))));
    }
    let place = place(&app.passwords).await?;
    let shared = app.clone();
    let session = work_in(place, move || {
        let (by, stored) = (by(&name, address), protect(&form.password)?);
        if !shared.db.set_password(&by, &link, &stored)? {
            return Ok(None);
        }
        let session = accounts::secret()?;
        let begun = shared.db.sign_in(&by, &stored, &hash(&session))?;
        Ok(begun.then_some(session))
    });
    let session = session.await?.ok_or_else(no_such_link)?;
    Ok((set_cookie(&session, ""), Redirect::to("/")).into_response())
}

// --- the pages -------------------------------------------------------------

#[derive(Deserialize)]
struct Search {
    #[serde(default)]
    q: String,
    #[serde(default)]
    show: String,
    #[serde(default)]
    page: usize,
}

async fn hosts(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Query(search): Query<Search>,
) -> Answer {
    let found = match find::is_expression(&search.q) {
        true => Some(find::matching(&app, &user, search.q.clone()).await?),
        false => None,
    };
    let html = work(move || {
        let mut hosts = app.db.hosts()?;
        online::mark(&mut hosts, Some(app.online.ids()));
        let upgrades = Upgrades::read(&app.db)?;
        pages::hosts(&user, hosts, &search, found, &upgrades, &app.commands)
    });
    Ok((Extension(WithForm), page(html.await?)).into_response())
}

async fn host(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path(name): Path<String>,
) -> Answer {
    let html = work(move || {
        let mut hosts = app.db.named(&name)?;
        online::mark(&mut hosts, Some(app.online.ids()));
        let Some(host) = hosts.first() else {
            return Ok(None);
        };
        let runs = app.db.runs(host.number, 10)?;
        let facts = app.db.facts(host.number)?.unwrap_or_default();
        let commands = app.db.commands_on(host.number, commands::ON_HOST)?;
        let is_joined = host.state == crate::db::State::Managed;
        let commands = is_joined.then(|| commands::on_host(&user, &commands));
        let page = pages::host(
            &user,
            host,
            hosts.len() - 1,
            &runs,
            commands.unwrap_or_default(),
            &facts,
            &Upgrades::read(&app.db)?,
        );
        page.map(Some)
    });
    html.await?.map(page).ok_or_else(|| {
        problem(
            StatusCode::NOT_FOUND,
            "Not on the manifest",
            "There is no host with this name.",
        )
    })
}

async fn changes(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let html = work(move || Ok(pages::changes(&user, &app.db.changes(50)?)));
    Ok(page(html.await?))
}

/// From the database only: the folder with the modules may not answer.
async fn modules(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let html = work(move || {
        let (versions, followed) = (app.db.modules(None)?, app.db.followed()?);
        let used = app.db.space_of_modules()?;
        Ok(pages::modules(&user, &versions, &followed, used))
    });
    Ok(page(html.await?))
}

async fn updates(Extension(user): Extension<User>) -> Answer {
    let html = work(move || Ok(pages::updates(&user, &Here::look(), None)));
    Ok(page(html.await?))
}

/// Look on GitHub for a newer server, and get the newest packages for hosts.
async fn check_for_updates(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let Ok(place) = app.looks.clone().try_acquire_owned() else {
        let text = "Somebody is looking for updates already.";
        return Err(problem(StatusCode::CONFLICT, "Not now", text));
    };
    let shared = app.clone();
    let html = work_in(place, move || {
        let newer = match updating::look() {
            Ok(newer) => newer.map(|version| version.to_string()),
            Err(e) => return Ok(Err(format!("{e:#}"))),
        };
        let got = releases::sync(&shared.db, &user.by(), &shared.store, releases::LATEST);
        let found = pages::Found {
            newer,
            hosts: shared.db.releases()?.first().map(|r| r.version.clone()),
            problem: got.err().map(|e| format!("{e:#}")),
        };
        Ok(Ok(pages::updates(&user, &Here::look(), Some(&found))))
    });
    match html.await? {
        Ok(html) => Ok(page(html)),
        Err(why) => Err(problem(
            StatusCode::BAD_GATEWAY,
            "Could not look for updates",
            &why,
        )),
    }
}

async fn upgrade_server(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let asked = work(move || {
        let here = Here::look();
        if !here.possible {
            return Ok(false);
        }
        if !here.going {
            let own = updating::OWN;
            app.db
                .noted(&user.by(), UPGRADE_SERVER, own, updating::request)?;
        }
        Ok(true)
    });
    match asked.await? {
        true => Ok(Redirect::to("/updates").into_response()),
        false => {
            let text = "This server cannot upgrade itself, as it does not run by systemd from its package.";
            Err(problem(StatusCode::CONFLICT, "Not upgraded", text))
        }
    }
}

async fn waiting(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let html = work(move || Ok(pages::waiting(&user, &app.db.hosts()?)));
    let mut answer = page(html.await?);
    answer.extensions_mut().insert(WithForm);
    Ok(answer)
}

#[derive(Deserialize)]
struct Decision {
    /// Of the host that was on the page.
    fingerprint: String,
    /// Whether the admin compared it. Only there if the box was ticked.
    compared: Option<String>,
}

async fn approve(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path(number): Path<i64>,
    Form(form): Form<Decision>,
) -> Answer {
    if form.compared.is_none() {
        let text = "Compare the fingerprint with the one that `caravel agent status` shows on the \
                    host, and tick the box.";
        return Err(problem(StatusCode::BAD_REQUEST, "Not approved", text));
    }
    decide(app, number, form, move |db, number| {
        db.approve(&user.by(), number)
    })
    .await
}

async fn refuse(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path(number): Path<i64>,
    Form(form): Form<Decision>,
) -> Answer {
    decide(app, number, form, move |db, number| {
        db.refuse(&user.by(), number)
    })
    .await
}

/// By its number and fingerprint: the host that was on the page, and no other.
async fn decide(
    app: Shared,
    number: i64,
    form: Decision,
    action: impl FnOnce(&Db, i64) -> Result<bool> + Send + 'static,
) -> Answer {
    let done = work(move || {
        let is_it = app
            .db
            .fingerprint(number)?
            .is_some_and(|f| f == form.fingerprint);
        Ok(is_it && action(&app.db, number)?)
    });
    match done.await? {
        true => Ok(Redirect::to("/waiting").into_response()),
        false => {
            let text = "This host no longer waits.";
            Err(problem(StatusCode::CONFLICT, "Nothing was done", text))
        }
    }
}

#[derive(Deserialize)]
pub struct LogSearch {
    #[serde(default)]
    q: String,
    /// The word of a kind, or nothing for all.
    #[serde(default)]
    kind: String,
    before: Option<i64>,
}

async fn audit(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Query(search): Query<LogSearch>,
) -> Answer {
    let html = work(move || {
        let kind = Kind::ALL.into_iter().find(|k| k.word() == search.kind);
        // More are of no use, and each word makes the search slower.
        let q: String = search.q.chars().take(200).collect();
        let q = (q.split_whitespace().take(10).collect::<Vec<_>>()).join(" ");
        let entries = (app.db).logbook(kind, &q, search.before, pages::ENTRIES)?;
        Ok(pages::audit(&user, &entries, &q, kind))
    });
    Ok((Extension(WithForm), page(html.await?)).into_response())
}

async fn style() -> Response {
    let kind = [(header::CONTENT_TYPE, "text/css; charset=utf-8")];
    (kind, pages::STYLE).into_response()
}

async fn icon() -> Response {
    let kind = [(header::CONTENT_TYPE, "image/svg+xml")];
    (kind, include_str!("icon.svg")).into_response()
}

fn routes(app: &Shared) -> Router {
    let open = Router::new()
        .route("/sign-in", get(sign_in_page).post(sign_in))
        .route("/sign-in/oidc", get(leave))
        .route(oidc::BACK, get(come_back))
        .route("/welcome/{link}", get(welcome_page).post(welcome))
        .route("/fixed/style.css", get(style))
        .route(
            "/fixed/hosts.js",
            get(|| async { find::script(pages::HOSTS_JS) }),
        )
        .route(
            "/fixed/logbook.js",
            get(|| async { find::script(pages::LOGBOOK_JS) }),
        )
        .route(
            "/fixed/lit.js",
            get(|| async { find::script(include_str!("vendor/lit.js")) }),
        )
        .route(
            "/fixed/ufuzzy.js",
            get(|| async { find::script(include_str!("vendor/ufuzzy.js")) }),
        )
        .route("/fixed/icon.svg", get(icon));
    // Every page is in one of these, with the right that it takes.
    let with = |action, routes: Router<Shared>| {
        routes.route_layer(middleware::from_fn_with_state(action, needs))
    };
    let door = |is_use| {
        let app = app.clone();
        middleware::from_fn_with_state(Door { app, is_use }, enter)
    };
    let admits = Router::new()
        .route("/waiting/{number}/approve", post(approve))
        .route("/waiting/{number}/refuse", post(refuse));
    let sees = Router::new()
        .route("/", get(hosts))
        .route("/find/list", get(find::list))
        .route("/find/hosts", get(find::expression))
        .route("/find/facts", get(find::facts))
        .route("/hosts/{name}", get(host))
        .route("/changes", get(changes))
        .route("/commands", get(commands::list))
        .route("/commands/{id}", get(commands::one))
        .route("/waiting", get(waiting));
    let form = |form| get(commands::begin_again).merge(form);
    let runs = Router::new()
        .route("/commands/begin", form(post(commands::begin)))
        .route("/commands/check", form(post(commands::check)))
        .route("/commands/run", form(post(commands::run)))
        .route("/hosts/{name}/upgrade", post(commands::upgrade))
        .route("/commands/{id}/cancel", post(commands::cancel))
        .route("/commands/{id}/hosts/{host}", get(commands::output))
        .layer(axum::extract::DefaultBodyLimit::max(commands::LARGEST_FORM));
    let upgrades = Router::new()
        .route("/updates", get(updates))
        .route("/updates/check", get(updates).post(check_for_updates))
        .route("/updates/server", get(updates).post(upgrade_server));
    let inside = Router::new()
        .route("/sign-out", post(sign_out))
        // Everybody sees their own.
        .route("/account", get(about::account))
        .route("/account/sign-out-others", post(about::sign_out_others))
        .route(
            "/account/tokens/add",
            get(about::account).post(about::add_token),
        )
        .route("/account/tokens/remove", post(about::remove_token))
        .merge(with(
            Action::SeeServer,
            Router::new().route("/server", get(about::server)),
        ))
        .merge(with(Action::SeeHost, sees))
        .merge(with(Action::AdmitHost, admits))
        .merge(with(Action::UpgradeServer, upgrades))
        .merge(with(Action::RunCommands, runs))
        .merge(with(
            Action::ReadModule,
            Router::new().route("/modules", get(modules)),
        ))
        .merge(with(
            Action::ReadAudit,
            Router::new().route("/audit", get(audit)),
        ))
        .route_layer(door(true));
    // Pages that browsers load by themselves go in here, with their rights as above. Otherwise a session would never end while one
    // of them is open.
    let by_itself = Router::new()
        .route(IDLE, get(idle))
        .route(IDLE_WITH_FORM, get(idle_with_form))
        .route_layer(door(false));
    let nothing = || async {
        problem(
            StatusCode::NOT_FOUND,
            "Uncharted waters",
            "There is no such page.",
        )
    };
    open.merge(inside)
        .merge(by_itself)
        .fallback(nothing)
        .layer(axum::extract::DefaultBodyLimit::max(MOST))
        .layer(middleware::from_fn(guard))
        .layer(middleware::from_fn(crate::http::hear_out))
        .with_state(app.clone())
}

// --- connections -----------------------------------------------------------

async fn serve(tcp: TcpStream, from: SocketAddr, tls: TlsAcceptor, routes: Router) {
    let Ok(Ok(stream)) = timeout(PATIENCE, tls.accept(tcp)).await else {
        return;
    };
    let routes = routes.layer(Extension(Address(from.ip().to_canonical())));
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(PATIENCE)
        .max_buf_size(16 * 1024);
    let connection = http.serve_connection(TokioIo::new(stream), TowerToHyperService::new(routes));
    let _ = timeout(LONGEST, connection).await;
}

/// Listen, and go on in the background.
pub async fn start(
    settings: &Settings,
    ca: &Ca,
    commands: Commands,
    online: Arc<Online>,
) -> Result<()> {
    let tls = Arc::new(RwLock::new(Arc::new(certificate::tls(settings)?)));
    let db = Db::of(settings)?;
    let oidc = settings.web.oidc.as_ref();
    let provider = oidc.map(|oidc| Provider::new(settings, oidc)).transpose()?;
    db.end_provided(provider.as_ref().map(Provider::issuer))?;
    let app = Arc::new(App {
        about: About::new(settings, ca)?,
        commands,
        db,
        online,
        takes_commands: settings.orchestration,
        store: Store::new(settings),
        looks: Arc::new(Semaphore::new(1)),
        searches: Arc::new(Semaphore::new(2)),
        searches_of: Mutex::default(),
        tries: Rate::new(TRIES),
        tries_for_name: Rate::new(TRIES_FOR_NAME),
        travels: Rate::new(TRAVELS),
        passwords: Arc::new(Semaphore::new(2)),
        provider,
        questions: Arc::new(Semaphore::new(8)),
        questions_again: sessions::places(),
        grants: Grants::default(),
        limits: settings.web.limits(),
    });
    let routes = routes(&app);
    let listener = listen(settings.web.address, settings.web.port).await?;
    say!("the web GUI is at {}", settings.web_address());
    let current = tls.clone();
    tokio::spawn(async move {
        // Apart from those for hosts, so that neither can take the places of the other.
        let places = Slots::new(50, 1000);
        loop {
            let Ok((tcp, from)) = listener.accept().await else {
                sleep(Duration::from_millis(200)).await;
                continue;
            };
            let Some(place) = places.take(owner(from.ip())) else {
                continue;
            };
            let _ = tcp.set_nodelay(true);
            let Ok(tls) = current.read().map(|tls| tls.clone()) else {
                continue;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                serve(tcp, from, tls.into(), routes).await;
                drop(place);
            });
        }
    });
    tokio::spawn(renew(settings.clone(), tls));
    tokio::spawn(sessions::tidy(app));
    Ok(())
}

/// Read the certificate again every hour, as something else may have renewed it.
async fn renew(settings: Settings, tls: Arc<RwLock<Arc<ServerConfig>>>) {
    loop {
        sleep(HOUR).await;
        let settings = settings.clone();
        match tokio::task::spawn_blocking(move || certificate::tls(&settings)).await {
            Ok(Ok(new)) => {
                if let Ok(mut tls) = tls.write() {
                    *tls = Arc::new(new);
                }
            }
            Ok(Err(e)) => complain!("{} {e:#}; the old one stays", output::warning()),
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_must_come_from_here() {
        let check = |pairs: &[(&'static str, &'static str)]| {
            let headers = pairs.iter().map(|(name, value)| {
                (
                    header::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            });
            is_from_here(&headers.collect())
        };
        let host = ("host", "a.example:9141");
        assert!(check(&[host, ("origin", "https://a.example:9141")]));
        for wrong in [
            "null",
            "https://evil.example",
            "http://a.example:9141",
            "https://a.example",
            "",
        ] {
            assert!(!check(&[host, ("origin", wrong)]), "{wrong}");
        }
        assert!(!check(&[host]));
        let site = ("sec-fetch-site", "same-site");
        assert!(!check(&[host, ("origin", "https://a.example:9141"), site]));
    }

    #[test]
    fn only_our_cookie_counts() {
        let good = "a".repeat(64);
        let read = |text: String| {
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, text.parse().unwrap());
            cookie(&headers, COOKIE)
        };
        assert_eq!(read(format!("x=1; {COOKIE}={good}")), Some(good.clone()));
        assert_eq!(read(format!("{COOKIE}x={good}")), None);
        assert_eq!(read(format!("{COOKIE}=short")), None);
        assert_eq!(read(format!("caravel={good}")), None);
    }
}
