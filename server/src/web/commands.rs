//! The pages about commands on hosts. Whoever gets past these is root on hosts: read "In the web GUI" in `docs/dev/SERVER_SECURITY.md` first.
//!
//! Running one takes two forms. The first one shows the command and its hosts, and the second one holds all of that, so that what runs is what
//! was shown.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use axum::extract::{Extension, Form, Path, Query, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use caravel_devkit::units::length;
use caravel_protocol::commands::{
    Id, NewCommand, Sent, State as OnHostState, Stream, TIMEOUT, WAIT,
};
use caravel_protocol::follow::word;
use caravel_protocol::messages::host_name;
use caravel_protocol::output::{Color, duration, plain};
use caravel_protocol::time::{readable, short, with_date};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::html::{Field, Html, Lines, html};
use super::pages::{Section, inside, query};
use super::{Answer, App, Search, Shared, User, WithForm, page, problem};
use crate::accounts;
use crate::commands::{add, check as check_command, matching};
use crate::db::command_pages::{Earlier, OneHost, Overview};
use crate::db::commands::Sender;
use crate::http::work;
use crate::rights::{Action, Rights};
use crate::text::bytes;
use crate::upgrade_hosts::{self, Fit, Upgrades};

/// The largest form with a command: the longest one, and the names and IDs of very many hosts.
pub const LARGEST_FORM: usize = 8 * 1024 * 1024;
/// Commands on one page, and on the page of a host.
const COMMANDS: u32 = 50;
pub const ON_HOST: u32 = 10;
/// Hosts on the page of a command, and bytes of each stream that they share there.
const HOSTS: usize = 50;
const SHARED: usize = 100_000;
/// Bytes on one page with all that a host printed.
const PART: usize = 200_000;
/// How many characters of a command are in a list.
const IN_LIST: usize = 100;
/// How often a page loads itself again: while something happens, and while a command only waits for hosts that are offline.
const SOON: u64 = 2;
const LATER: u64 = 30;
/// A host that is online has a command before this.
const FRESH: time::Duration = time::Duration::seconds(10);

// --- for every request ------------------------------------------------------

/// Whether the form that comes to this address can be large. It is only read once it is known who sends it.
pub fn is_large_form(path: &str) -> bool {
    path.starts_with("/commands/")
}

/// The largest form that these rights may send to an address where one can be large.
pub fn largest_form(rights: &Rights, usual: usize) -> usize {
    match rights.may_some(Action::RunCommands) {
        true => LARGEST_FORM,
        false => usual,
    }
}

/// Whether a person asked for this address. A page that loads itself again adds a word, so that it does not keep a session alive.
pub fn is_click(address: &Uri) -> bool {
    let query = address.query().unwrap_or_default();
    !query.split('&').any(|pair| pair == "auto")
}

// --- running one -------------------------------------------------------------

/// What somebody typed.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Asked {
    command: String,
    /// Names and patterns, with commas in between.
    hosts: String,
    timeout: String,
    wait: String,
    /// Only there if the box was ticked.
    sensitive: Option<String>,
}

impl Asked {
    /// An empty form, for these hosts.
    fn nothing(hosts: String) -> Self {
        Self {
            hosts,
            timeout: TIMEOUT.into(),
            wait: WAIT.into(),
            ..Self::default()
        }
    }

    /// The same as a command for the hosts with these names.
    fn command(&self, hosts: Vec<String>) -> Result<NewCommand, String> {
        let seconds = |text: &str| -> Result<u64, String> {
            let length = length(text.trim()).map_err(|e| format!("{e:#}"))?;
            Ok(length.as_secs())
        };
        Ok(NewCommand {
            command: self.command.clone(),
            hosts,
            sensitive: self.sensitive.is_some(),
            wait: seconds(&self.wait)?,
            timeout: seconds(&self.timeout)?,
        })
    }
}

/// What was on the page with the button that runs it.
#[derive(Serialize, Deserialize)]
struct Shown {
    /// One form is one command, however often it is sent.
    key: String,
    asked: Asked,
    /// The name and ID of each host.
    hosts: Vec<(String, String)>,
}

impl Shown {
    /// For a field of the form. Browsers change line breaks in fields, and people cannot see all characters, so it is not the text itself.
    fn write(&self) -> anyhow::Result<String> {
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }

    fn read(field: &str) -> Option<Self> {
        let shown: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(field).ok()?).ok()?;
        accounts::is_secret(&shown.key).then_some(shown)
    }
}

fn if_on(app: &App) -> Result<(), Response> {
    match app.takes_commands {
        true => Ok(()),
        false => Err(problem(
            StatusCode::FORBIDDEN,
            "Commands are turned off",
            OFF,
        )),
    }
}

const OFF: &str = "Commands are turned off on this server, by `orchestration` in server.toml.";

/// The hosts that a new form would be about, if everything in it can be sent.
fn prepare(app: &App, user: &User, asked: &Asked) -> anyhow::Result<Result<Shown, String>> {
    let wanted = asked.hosts.split(',').map(str::trim);
    let wanted: Vec<String> = wanted.filter(|w| !w.is_empty()).map(String::from).collect();
    let may = |name: &str| user.rights.may(Action::RunCommands, name);
    let hosts = match matching(&app.db, &wanted, may)? {
        Ok(hosts) => hosts,
        Err(why) => return Ok(Err(why)),
    };
    let names = hosts.iter().map(|(name, _)| name.clone()).collect();
    let checked = asked.command(names).and_then(|new| check_command(&new));
    if let Err(why) = checked {
        return Ok(Err(why));
    }
    Ok(Ok(Shown {
        key: accounts::secret()?,
        asked: asked.clone(),
        hosts,
    }))
}

/// Show the hosts and the command, or the first form again with what is wrong in it. `refused` is why nothing was sent just now.
async fn show(app: Shared, user: User, asked: Asked, refused: Option<String>) -> Answer {
    let made = work(move || {
        let prepared = prepare(&app, &user, &asked)?;
        let mut wrong: Vec<String> = refused.into_iter().collect();
        let status = match (&prepared, wrong.is_empty()) {
            (_, false) => StatusCode::CONFLICT,
            (Err(_), _) => StatusCode::BAD_REQUEST,
            (Ok(_), _) => StatusCode::OK,
        };
        let sure = match prepared {
            Ok(shown) => Some(are_you_sure(&app, &user, &shown)?),
            Err(why) => {
                wrong.push(why);
                None
            }
        };
        let wrong: Html = (wrong.iter())
            .map(|why| html!("<p class=\"bad\" role=\"alert\">{}</p>", why))
            .collect();
        let (title, more) = match sure.is_some() {
            true => ("Run this command?", html!("<h2>Change it</h2>")),
            false => ("Commands", Html::default()),
        };
        let form = form(&user, &asked);
        let body = html!("{}{}{}{}", wrong, sure.unwrap_or_default(), more, form);
        Ok((status, inside(&user, Section::Commands, title, body)))
    });
    let (status, html) = made.await?;
    Ok((status, Extension(WithForm), page(html)).into_response())
}

pub async fn check(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Form(mut asked): Form<Asked>,
) -> Answer {
    if_on(&app)?;
    // Every browser sends line breaks like this, whatever somebody typed.
    asked.command = asked.command.replace("\r\n", "\n").replace('\r', "\n");
    show(app, user, asked, None).await
}

#[derive(Deserialize)]
pub struct Sending {
    shown: String,
}

/// Send what was shown, to the hosts that were shown.
pub async fn run(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Form(form): Form<Sending>,
) -> Answer {
    if_on(&app)?;
    let Some(shown) = Shown::read(&form.shown) else {
        let text = "This form is damaged, so nothing was sent.";
        return Err(problem(StatusCode::BAD_REQUEST, "Not sent", text));
    };
    let Shown { key, asked, hosts } = shown;
    let names = hosts.iter().map(|(name, _)| name.clone()).collect();
    let new = asked.command(names);
    let (shared, by, rights) = (app.clone(), user.by(), user.rights.clone());
    let session = user.session.clone();
    let sent = work(move || {
        let new = match new {
            Ok(new) => new,
            Err(why) => return Ok(Err(why)),
        };
        let ids: HashMap<String, String> = hosts.into_iter().collect();
        let sender = Sender::Page {
            session: &session,
            key: &key,
            ids: &ids,
        };
        let may = |name: &str| rights.may(Action::RunCommands, name);
        add(&shared.db, shared.takes_commands, &by, &new, &sender, may)
    });
    match sent.await? {
        Ok(id) => {
            app.online.news.notify_one();
            Ok(Redirect::to(&format!("/commands/{}", id.as_str())).into_response())
        }
        Err(why) => show(app, user, asked, Some(format!("Nothing was sent: {why}."))).await,
    }
}

#[derive(Deserialize)]
pub struct Upgrading {
    key: String,
    /// Of the host that was on the page.
    id: String,
    /// The list of hosts to show again, or nothing for the page of the host.
    back: String,
}

/// Have a host upgrade Caravel. The button is the only question: the command is always the same, and only ever leads to a newer version.
pub async fn upgrade(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path(name): Path<String>,
    Form(form): Form<Upgrading>,
) -> Answer {
    if_on(&app)?;
    let name = host_name(&name).map_err(|_| {
        problem(
            StatusCode::BAD_REQUEST,
            "Not upgraded",
            "This is not the name of a host.",
        )
    })?;
    // Read and written again, so that nothing but a search can be in it.
    let search = serde_urlencoded::from_str::<Search>(&form.back);
    let back = match (form.back.is_empty(), search) {
        (false, Ok(search)) => format!("/?{}", query(&search, search.page)),
        _ => format!("/hosts/{name}"),
    };
    let shared = app.clone();
    let sent = work(move || {
        if !accounts::is_secret(&form.key) {
            return Ok(Err("this form is damaged".into()));
        }
        let ids = HashMap::from([(name.clone(), form.id.clone())]);
        let sender = Sender::Page {
            session: &user.session,
            key: &form.key,
            ids: &ids,
        };
        let may = |name: &str| user.rights.may(Action::RunCommands, name);
        // The page can be older than the last report of the host.
        let host = shared
            .db
            .hosts()?
            .into_iter()
            .find(|host| host.id == form.id && host.name == name);
        match host.map(|host| Upgrades::read(&shared.db).map(|all| all.fit(&host))) {
            Some(Ok(Fit::UpToDate(_))) => return Ok(Ok(None)),
            Some(Ok(Fit::No(why))) => return Ok(Err(format!("{name} cannot be upgraded: {why}"))),
            Some(Err(e)) => return Err(e),
            // `add` says what is wrong if there is none.
            Some(Ok(Fit::Yes(_))) | None => {}
        }
        let new = upgrade_hosts::command(vec![name]);
        add(
            &shared.db,
            shared.takes_commands,
            &user.by(),
            &new,
            &sender,
            may,
        )
        .map(|sent| sent.map(Some))
    });
    match sent.await? {
        // It has this version already.
        Ok(None) => Ok(Redirect::to(&back).into_response()),
        Ok(Some(_)) => {
            app.online.news.notify_one();
            Ok(Redirect::to(&back).into_response())
        }
        Err(why) => {
            let text = format!("Nothing was sent: {why}.");
            Err(problem(StatusCode::CONFLICT, "Not upgraded", &text))
        }
    }
}

#[derive(Deserialize)]
pub struct Chosen {
    hosts: String,
}

/// The form for a command on the hosts that are in the list. A POST, as their names can be too long for an address. It sends nothing yet.
pub async fn begin(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Form(chosen): Form<Chosen>,
) -> Answer {
    if_on(&app)?;
    let form = form(&user, &Asked::nothing(chosen.hosts));
    let html = inside(&user, Section::Commands, "Run a command", form);
    Ok((Extension(WithForm), page(html)).into_response())
}

/// For whoever comes back to the address of a form.
pub async fn begin_again() -> Redirect {
    Redirect::to("/commands")
}

fn no_command() -> Response {
    let text = "There is no command with this ID.";
    problem(StatusCode::NOT_FOUND, "Not in the logbook", text)
}

pub async fn cancel(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
) -> Answer {
    let id = Id::parse(&id).map_err(|_| no_command())?;
    let (shared, asked) = (app.clone(), id.clone());
    let found = work(move || {
        let Some(command) = shared.db.overview(&asked)? else {
            return Ok(false);
        };
        // If it is over already, its page says so.
        shared.db.cancel(&user.by(), command.number)?;
        Ok(true)
    });
    if !found.await? {
        return Err(no_command());
    }
    app.online.news.notify_one();
    Ok(Redirect::to(&format!("/commands/{}", id.as_str())).into_response())
}

// --- looking at them ----------------------------------------------------------

#[derive(Deserialize)]
pub struct Listing {
    before: Option<i64>,
    /// Hosts to fill in. There is no such thing for the command: a link could then put one there.
    #[serde(default)]
    hosts: String,
}

pub async fn list(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Query(asked): Query<Listing>,
) -> Answer {
    let html = work(move || {
        let commands = app.db.commands_before(asked.before, COMMANDS)?;
        let form = match (user.may(Action::RunCommands), app.takes_commands) {
            (_, false) => html!("<p class=\"warn\">{}</p>", OFF),
            (true, _) => form(&user, &Asked::nothing(asked.hosts)),
            (false, _) => Html::default(),
        };
        let body = html!("{}{}", form, table(&user, &commands));
        Ok(inside(&user, Section::Commands, "Commands", body))
    });
    Ok((Extension(WithForm), page(html.await?)).into_response())
}

#[derive(Deserialize)]
pub struct Part {
    /// Only the hosts in this state.
    state: Option<OnHostState>,
    #[serde(default)]
    page: usize,
    /// Without the output, until somebody opens it. In the address, so that it stays when the page loads itself again.
    #[serde(default)]
    closed: bool,
}

/// A host, and the end of what it printed.
struct Card {
    host: OneHost,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

pub async fn one(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path(id): Path<String>,
    Query(part): Query<Part>,
) -> Answer {
    let id = Id::parse(&id).map_err(|_| no_command())?;
    let made = work(move || {
        let Some(command) = app.db.overview(&id)? else {
            return Ok(None);
        };
        let (number, skip) = (
            command.number,
            part.page.saturating_sub(1).min(10_000) * HOSTS,
        );
        let hosts = app.db.hosts_of_command(number, part.state, skip, HOSTS)?;
        let each = SHARED / hosts.len().max(1);
        let mut cards = vec![];
        for mut host in hosts {
            let is_online = |id: &String| app.online.is_online(id);
            host.on.online = Some(host.id.as_ref().is_some_and(is_online));
            let end = |stream, here| match user.may(Action::RunCommands) && here > 0 {
                true => (app.db).end_of_output(number, &host.on.name, stream, each),
                false => Ok(vec![]),
            };
            let stdout = end(Stream::Stdout, host.stdout_here)?;
            let stderr = end(Stream::Stderr, host.stderr_here)?;
            cards.push(Card {
                host,
                stdout,
                stderr,
            });
        }
        let again = again(&command).map(|pause| (pause, address(&id, &part, "auto&")));
        Ok(Some((one_command(&user, &command, &cards, &part), again)))
    });
    let (html, again) = made.await?.ok_or_else(no_command)?;
    let mut answer = page(html);
    if let Some((pause, address)) = again
        && let Ok(value) = format!("{pause}; url={address}").parse()
    {
        answer.headers_mut().insert(header::REFRESH, value);
    }
    Ok(answer)
}

/// In how many seconds the page of a command should be loaded again, unless it is over.
fn again(command: &Overview) -> Option<u64> {
    let (waiting, running) = going_on(&command.listed.hosts);
    let is_fresh = OffsetDateTime::now_utc() - command.listed.sent.made_at < FRESH;
    match (waiting, running) {
        (0, 0) => None,
        (_, 0) if !is_fresh => Some(LATER),
        _ => Some(SOON),
    }
}

fn going_on(hosts: &BTreeMap<String, u64>) -> (u64, u64) {
    let count = |state| hosts.get(&key(state)).copied().unwrap_or(0);
    (count(OnHostState::Waiting), count(OnHostState::Running))
}

/// The page of a command with these hosts. `more` comes first after the `?`.
fn address(id: &Id, part: &Part, more: &str) -> String {
    let state = part.state.map(|state| format!("state={}&", key(state)));
    let (id, state) = (id.as_str(), state.unwrap_or_default());
    let closed = if part.closed { "closed=true&" } else { "" };
    format!(
        "/commands/{id}?{more}{state}{closed}page={}",
        part.page.max(1)
    )
}

/// The word of a state in the database and in an address, such as `timed_out`.
fn key(state: OnHostState) -> String {
    let word = serde_json::to_value(state).unwrap_or_default();
    word.as_str().unwrap_or_default().into()
}

#[derive(Deserialize)]
pub struct Piece {
    stream: Option<Stream>,
    #[serde(default)]
    from: usize,
}

/// All that one host printed, in parts.
pub async fn output(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Path((id, name)): Path<(String, String)>,
    Query(piece): Query<Piece>,
) -> Answer {
    let id = Id::parse(&id).map_err(|_| no_command())?;
    let html = work(move || {
        let Some(command) = app.db.overview(&id)? else {
            return Ok(None);
        };
        let Some(host) = app.db.host_of_command(command.number, &name)? else {
            return Ok(None);
        };
        let stream = piece.stream.unwrap_or(Stream::Stdout);
        // A few bytes more, for a character that is on the border.
        let (from, most) = (piece.from.min(LARGEST_FORM), PART + 3);
        let part = (app.db).part_of_output(command.number, &host.on.name, stream, from, most)?;
        Ok(Some(all_output(&user, &id, &host, stream, from, &part)))
    });
    html.await?.map(page).ok_or_else(no_command)
}

// --- what they look like ------------------------------------------------------

fn form(user: &User, asked: &Asked) -> Html {
    let ticked = match asked.sensitive.is_some() {
        true => html!(" checked"),
        false => Html::default(),
    };
    // Closed as long as nothing in them is unusual.
    let usual = Asked::nothing(String::new());
    let is_usual =
        asked.sensitive.is_none() && (&asked.timeout, &asked.wait) == (&usual.timeout, &usual.wait);
    let open = match is_usual {
        true => Html::default(),
        false => html!(" open"),
    };
    html!(
        "<form method=\"post\" action=\"/commands/check\" class=\"command card\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
         <label><span>Command <small>runs as root, with <code>/bin/sh</code></small></span>\
         <textarea name=\"command\" rows=\"4\" required spellcheck=\"false\" autocapitalize=\"none\" placeholder=\"systemctl restart nginx\">\n{}</textarea></label>\
         <label><span>Hosts <small>names, or patterns such as <code>web*</code></small></span>\
         <input name=\"hosts\" value=\"{}\" placeholder=\"web*,db1\" autocapitalize=\"none\" spellcheck=\"false\" required></label>\
         <details class=\"options\"{}><summary>Options</summary><div>\
         <label><span>May run for</span><input name=\"timeout\" value=\"{}\" size=\"6\"></label>\
         <label><span>Waits for offline hosts for</span><input name=\"wait\" value=\"{}\" size=\"6\"></label>\
         <label class=\"box\"><input type=\"checkbox\" name=\"sensitive\" value=\"yes\"{}> Sensitive: keep the text of the command out of all logs and lists</label>\
         </div></details><button class=\"primary\">Review</button></form>",
        user.form,
        Field(&asked.command),
        asked.hosts,
        open,
        asked.timeout,
        asked.wait,
        ticked
    )
}

/// Everything about a command that is not sent yet, and the button that sends it.
fn are_you_sure(app: &App, user: &User, shown: &Shown) -> anyhow::Result<Html> {
    let names: Html = (shown.hosts.iter())
        .map(|(name, id)| match app.online.is_online(id) {
            true => html!("<li>{}</li>", name),
            false => html!("<li>{} <span class=\"warn\">(offline)</span></li>", name),
        })
        .collect();
    let button = match shown.hosts.len() {
        1 => "Run on 1 host".to_string(),
        n => format!("Run on {n} hosts"),
    };
    let sensitive = match shown.asked.sensitive.is_some() {
        true => html!(
            "<p>It is sensitive: its text is only shown here, and not kept once all hosts are done.</p>"
        ),
        false => Html::default(),
    };
    Ok(html!(
        "<div class=\"card sure\"><p>This runs as root:</p><pre class=\"shell\">{}</pre>\
         <ul class=\"names\">{}</ul><p class=\"soft\">It may run for {}, and waits for hosts that are offline for {}.</p>{}\
         <form method=\"post\" action=\"/commands/run\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
         <input type=\"hidden\" name=\"shown\" value=\"{}\"><button class=\"primary run\">{}</button></form></div>",
        Lines(&shown.asked.command),
        names,
        shown.asked.timeout,
        shown.asked.wait,
        sensitive,
        user.form,
        shown.write()?,
        button
    ))
}

/// The text of a command in a list, for those who may see it.
fn text_of(user: &User, sent: &Sent) -> Html {
    match (user.may(Action::RunCommands), &sent.command) {
        (true, Some(text)) => html!("<code>{}</code>", plain(text, IN_LIST)),
        (true, None) => html!("<span class=\"soft\">(sensitive)</span>"),
        (false, _) => html!("Command {}", sent.id.short()),
    }
}

/// The color of a state in the bar.
fn color_of(state: OnHostState) -> &'static str {
    match state {
        OnHostState::Ok => "good",
        OnHostState::Failed | OnHostState::TimedOut | OnHostState::Refused => "bad",
        OnHostState::Running => "busy",
        OnHostState::Waiting => "idle",
        OnHostState::Canceled | OnHostState::Expired | OnHostState::Unknown => "off",
    }
}

/// How far a command is: a part for each state, as wide as it has hosts. No style in the page itself, as the policy allows none.
fn bar(hosts: &BTreeMap<String, u64>) -> Html {
    let all: u64 = hosts.values().sum();
    let mut at = 0;
    let parts: Html = (OnHostState::ALL.iter())
        .filter_map(|state| {
            let n = *hosts.get(&key(*state))?;
            let part = html!(
                "<rect class=\"{}\" x=\"{}\" width=\"{}\" height=\"1\"/>",
                color_of(*state),
                at.to_string(),
                n.to_string()
            );
            at += n;
            Some(part)
        })
        .collect();
    html!(
        "<svg class=\"bar\" viewBox=\"0 0 {} 1\" preserveAspectRatio=\"none\" aria-hidden=\"true\">{}</svg>",
        all.max(1).to_string(),
        parts
    )
}

/// Such as `2 ok, 1 timed out`.
fn counts(hosts: &BTreeMap<String, u64>) -> String {
    let counts = hosts
        .iter()
        .map(|(state, n)| format!("{n} {}", state.replace('_', " ")));
    counts.collect::<Vec<_>>().join(", ")
}

fn table(user: &User, commands: &[Overview]) -> Html {
    let Some(last) = commands.last() else {
        return html!("<p class=\"soft\">No orders were given yet.</p>");
    };
    let rows: Html = (commands.iter())
        .map(|command| {
            let sent = &command.listed.sent;
            html!(
                "<li><a href=\"/commands/{}\"><span class=\"text\">{}</span><span class=\"how\">{}{}</span>\
                 <span class=\"soft\">{}, by {}</span></a></li>",
                sent.id.as_str(),
                text_of(user, sent),
                bar(&command.listed.hosts),
                counts(&command.listed.hosts),
                with_date(sent.made_at),
                sent.by
            )
        })
        .collect();
    let older = match commands.len() == COMMANDS as usize {
        true => html!(
            "<p><a href=\"/commands?before={}\">Older</a></p>",
            last.number
        ),
        false => Html::default(),
    };
    html!(
        "<h2>History</h2><ol class=\"commands\">{}</ol>{}",
        rows,
        older
    )
}

/// How a command stands on a host, as the command line says it. What the host says about it is only for those who may see its output.
fn state_of(user: &User, host: &OneHost, until: OffsetDateTime) -> (Html, String) {
    let mut on = host.on.clone();
    if !user.may(Action::RunCommands) {
        on.error = None;
    }
    let (word, color, why) = word(&on, until);
    let class = match color {
        Color::Green => "good",
        Color::Red => "bad",
        _ if on.state == OnHostState::Running => "busy",
        _ => "off",
    };
    let state = html!("<span class=\"badge {}\">{}</span>", class, word);
    (state, why.unwrap_or_default())
}

fn one_command(user: &User, command: &Overview, cards: &[Card], part: &Part) -> Html {
    let (sent, hosts) = (&command.listed.sent, &command.listed.hosts);
    let id = &sent.id;
    let text = match (user.may(Action::RunCommands), &sent.command) {
        (false, _) => html!("<p class=\"soft\">Only admins see the command and its output.</p>"),
        (true, Some(text)) => html!("<pre class=\"shell\">{}</pre>", Lines(text)),
        (true, None) => html!("<p class=\"soft\">(sensitive)</p>"),
    };
    let all: u64 = hosts.values().sum();
    let closed = part.closed;
    let link = |state: Option<OnHostState>, text: String| {
        let current = match part.state == state {
            true => html!(" aria-current=\"true\""),
            false => Html::default(),
        };
        html!(
            "<a href=\"{}\"{}>{}</a>",
            address(
                id,
                &Part {
                    state,
                    page: 1,
                    closed
                },
                ""
            ),
            current,
            text
        )
    };
    let states: Html = (hosts.iter())
        .filter_map(|(state, n)| {
            let known = serde_json::from_value(state.as_str().into()).ok()?;
            let text = format!("{n} {}", state.replace('_', " "));
            Some(link(Some(known), text))
        })
        .collect();
    let (waiting, running) = going_on(hosts);
    let is_over = waiting + running == 0;
    let cancel = match user.may(Action::RunCommands) && !is_over {
        true => html!(
            "<form method=\"post\" action=\"/commands/{}/cancel\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
             <button>Cancel it</button></form>",
            id.as_str(),
            user.form
        ),
        false => Html::default(),
    };
    let rows: Html = (cards.iter())
        .map(|card| row(user, sent, card, !closed))
        .collect();
    let fitting = match part.state {
        Some(state) => hosts.get(&key(state)).copied().unwrap_or(0),
        None => all,
    };
    let (pages, at) = (fitting.div_ceil(HOSTS as u64), part.page.max(1));
    let more = match pages > 1 {
        true => {
            let to = |page: usize, text: &str| {
                let state = part.state;
                html!(
                    " <a href=\"{}\">{}</a>",
                    address(
                        id,
                        &Part {
                            state,
                            page,
                            closed
                        },
                        ""
                    ),
                    text
                )
            };
            let before = (at > 1).then(|| to(at - 1, "Previous"));
            let after = ((at as u64) < pages).then(|| to(at + 1, "Next"));
            let links = (before.unwrap_or_default(), after.unwrap_or_default());
            html!(
                "<p>Page {} of {}{}{}</p>",
                at,
                pages.to_string(),
                links.0,
                links.1
            )
        }
        false => Html::default(),
    };
    let length = short(Duration::from_secs(sent.timeout_seconds));
    let has_output =
        |c: &Card| printed(&c.host, Stream::Stdout) + printed(&c.host, Stream::Stderr) > 0;
    let all_or_none = match user.may(Action::RunCommands) && cards.iter().any(has_output) {
        true => html!(
            "<a class=\"button\" href=\"{}\">{}</a>",
            address(
                id,
                &Part {
                    state: part.state,
                    page: part.page,
                    closed: !closed
                },
                ""
            ),
            if closed { "Expand all" } else { "Collapse all" }
        ),
        false => Html::default(),
    };
    let body = html!(
        "{}<p class=\"soft\">Sent {}, by {}. May run for {}. Hosts could get it until {}.</p>\
         {}<div class=\"finder\"><p class=\"states\">{}{}</p><div class=\"beside\">{}{}</div></div><div class=\"results\">{}</div>{}",
        text,
        with_date(sent.made_at),
        sent.by,
        length,
        readable(sent.until),
        bar(hosts),
        link(
            None,
            if all == 1 {
                "1 host".into()
            } else {
                format!("{all} hosts")
            }
        ),
        states,
        all_or_none,
        cancel,
        rows,
        more
    );
    inside(
        user,
        Section::Commands,
        &format!("Command {}", id.short()),
        body,
    )
}

fn row(user: &User, sent: &Sent, card: &Card, is_open: bool) -> Html {
    let (host, on) = (&card.host, &card.host.on);
    let (state, why) = state_of(user, host, sent.until);
    let took = on.duration_ms.map(duration).unwrap_or_default();
    let line = html!(
        "<strong>{}</strong>{}<span class=\"soft\">{}</span><span class=\"soft\">{}</span>",
        on.name,
        state,
        took,
        why
    );
    let has_output = printed(host, Stream::Stdout) + printed(host, Stream::Stderr) > 0;
    if !user.may(Action::RunCommands) || !has_output {
        return html!("<div class=\"result\">{}</div>", line);
    }
    let open = match is_open {
        true => html!(" open"),
        false => Html::default(),
    };
    let output: Html = [
        (Stream::Stdout, &card.stdout, host.stdout_here),
        (Stream::Stderr, &card.stderr, host.stderr_here),
    ]
    .into_iter()
    .map(|(stream, end, here)| end_of(&sent.id, host, stream, end, here))
    .collect();
    html!(
        "<details class=\"result\"{}><summary>{}</summary><div>{}</div></details>",
        open,
        line,
        output
    )
}

/// A stream in an address, and for people.
fn words(stream: Stream) -> (&'static str, &'static str) {
    match stream {
        Stream::Stdout => ("stdout", "Standard output"),
        Stream::Stderr => ("stderr", "Standard error"),
    }
}

fn printed(host: &OneHost, stream: Stream) -> u64 {
    match stream {
        Stream::Stdout => host.on.stdout_bytes,
        Stream::Stderr => host.on.stderr_bytes,
    }
}

/// The end of a stream, and where the rest is.
fn end_of(id: &Id, host: &OneHost, stream: Stream, end: &[u8], here: u64) -> Html {
    let printed = printed(host, stream);
    if printed == 0 {
        return Html::default();
    }
    let ((stream, name), size) = (words(stream), end.len() as u64);
    let label = match stream {
        "stderr" => html!("<p class=\"soft\">{}</p>", name),
        _ => Html::default(),
    };
    let text = match size {
        0 => Html::default(),
        _ => html!("<pre>{}</pre>", Lines(&text(end, size < here))),
    };
    let rest = match size {
        // It was deleted after a while.
        0 => html!("<p class=\"soft\">The output is not here any more.</p>"),
        _ if size < here => html!(
            "<p class=\"soft\">This is the end of it. <a href=\"/commands/{}/hosts/{}?stream={}\">Show all {}</a></p>",
            id.as_str(),
            host.on.name,
            stream,
            bytes(here)
        ),
        _ => Html::default(),
    };
    html!("{}{}{}{}", label, text, rest, missing(host, printed, here))
}

/// How much the server never got, or did not keep.
fn missing(host: &OneHost, printed: u64, here: u64) -> Html {
    match printed.saturating_sub(here) {
        gone if gone > 0 && host.on.state.is_final() => {
            html!("<p class=\"soft\">{} more were not kept.</p>", bytes(gone))
        }
        _ => Html::default(),
    }
}

/// Output as text. If it was cut at its beginning, that can be in the middle of a character, whose rest is left out.
fn text(output: &[u8], is_cut: bool) -> String {
    let rest = output
        .iter()
        .take(3)
        .take_while(|b| **b & 0b1100_0000 == 0b1000_0000);
    let skip = if is_cut { rest.count() } else { 0 };
    String::from_utf8_lossy(output.get(skip..).unwrap_or_default()).into_owned()
}

fn all_output(
    user: &User,
    id: &Id,
    host: &OneHost,
    stream: Stream,
    from: usize,
    part: &[u8],
) -> Html {
    let here = match stream {
        Stream::Stdout => host.stdout_here,
        Stream::Stderr => host.stderr_here,
    };
    let link = |stream: Stream, from: usize, text: &str| {
        html!(
            " <a href=\"/commands/{}/hosts/{}?stream={}&amp;from={}\">{}</a>",
            id.as_str(),
            host.on.name,
            words(stream).0,
            from,
            text
        )
    };
    // Whatever begins in this part belongs to it, up to its last byte.
    let rest = part
        .iter()
        .skip(PART)
        .take_while(|b| **b & 0b1100_0000 == 0b1000_0000);
    let shown = part.get(..PART + rest.count()).unwrap_or(part);
    let before = (from > 0).then(|| link(stream, from.saturating_sub(PART), "Previous"));
    let is_last = (from + PART) as u64 >= here;
    let after = (!is_last).then(|| link(stream, from + PART, "Next"));
    let text = match shown.is_empty() {
        true => html!("<p class=\"soft\">Nothing is here.</p>"),
        false => html!("<pre>{}</pre>", Lines(&text(shown, from > 0))),
    };
    let body = html!(
        "<p>Command <a href=\"/commands/{}\">{}</a>:{}{}</p><h2>{}, {}</h2><p>From byte {}.{}{}</p>{}{}",
        id.as_str(),
        id.short(),
        link(Stream::Stdout, 0, "Standard output"),
        link(Stream::Stderr, 0, "Standard error"),
        words(stream).1,
        bytes(here),
        from,
        before.unwrap_or_default(),
        after.unwrap_or_default(),
        text,
        missing(host, printed(host, stream), here)
    );
    inside(
        user,
        Section::Commands,
        &format!("Output of {}", host.on.name),
        body,
    )
}

/// The part of the page of a host.
pub fn on_host(user: &User, commands: &[Earlier]) -> Html {
    if commands.is_empty() {
        return Html::default();
    }
    let rows: Html = (commands.iter())
        .map(|Earlier { sent, on }| {
            let (state, _) = state_of(user, on, sent.until);
            html!(
                "<li><a href=\"/commands/{}\"><span class=\"text\">{}</span><span class=\"how\">{}</span>\
                 <span class=\"soft\">{}, by {}</span></a></li>",
                sent.id.as_str(),
                text_of(user, sent),
                state,
                with_date(sent.made_at),
                sent.by
            )
        })
        .collect();
    html!(
        "<h2>Last commands</h2><ol class=\"commands short\">{}</ol>",
        rows
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_loads_itself_is_no_click() {
        let is_click = |address: &str| is_click(&address.parse().unwrap());
        assert!(!is_click("/commands/x?auto") && !is_click("/commands/x?auto&page=1"));
        for address in [
            "/commands/x",
            "/x?",
            "/x?page=1&automatic",
            "/x?state=auto",
            "/auto",
        ] {
            assert!(is_click(address), "{address}");
        }
        let id = Id::random().unwrap();
        let (state, page) = (Some(OnHostState::TimedOut), 3);
        let address = address(
            &id,
            &Part {
                state,
                page,
                closed: true,
            },
            "auto&",
        );
        assert!(
            address.ends_with("?auto&state=timed_out&closed=true&page=3") && !is_click(&address)
        );
    }

    #[test]
    fn a_command_goes_on_until_all_states_are_final() {
        for state in OnHostState::ALL {
            let hosts = BTreeMap::from([(key(state), 1)]);
            assert_eq!(going_on(&hosts) == (0, 0), state.is_final(), "{state:?}");
        }
    }

    #[test]
    fn what_was_shown_comes_back_as_it_was() {
        let command = "a\r\nb\t\u{a0}\u{202e}\"</textarea>&\u{1}";
        let shown = |key: &str| Shown {
            key: key.into(),
            asked: Asked {
                command: command.into(),
                ..Asked::nothing("web*".into())
            },
            hosts: vec![("web1".into(), "id".into())],
        };
        let field = shown(&"a".repeat(64)).write().unwrap();
        assert!(
            field
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        );
        let read = Shown::read(&field).unwrap();
        assert_eq!(
            (read.asked.command.as_str(), read.hosts.len()),
            (command, 1)
        );
        assert!(Shown::read(&shown("short").write().unwrap()).is_none());
        for broken in ["", "e30", "!", &field[1..]] {
            assert!(Shown::read(broken).is_none(), "{broken}");
        }
    }

    #[test]
    fn a_character_on_a_border_is_whole_or_not_there() {
        assert_eq!(text("é".as_bytes(), false), "é");
        assert_eq!(text(&"éa".as_bytes()[1..], true), "a");
        assert_eq!(text(b"\xffa\xc3", true), "\u{fffd}a\u{fffd}");
        assert_eq!(text(b"\x80\x80\x80\x80a", true), "\u{fffd}a");
        assert_eq!(text(b"", true), "");
    }
}
