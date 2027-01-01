//! What the pages look like. Everything that is filled in is escaped: see `html.rs`.

use std::collections::HashSet;
use std::sync::LazyLock;

use aws_lc_rs::digest::{SHA256, digest};
use caravel_protocol::commands::Id;
use caravel_protocol::output::plain;
use caravel_protocol::release::BOOK;
use caravel_protocol::report::Status;
use caravel_protocol::signed::Version;
use caravel_protocol::time::{readable, with_date};
use serde::Serialize;
use serde_json::Value;

use super::html::{Html, html};
use super::oidc::Provider;
use super::{Search, User, find};
use crate::accounts::{SHORTEST, secret};
use crate::db::{Entry, Followed, Host, Kept, Kind, Run, State};
use crate::installing::Commands;
use crate::online::seen;
use crate::rights::Action;
use crate::text::bytes;
use crate::text::{ago, counted, describe};
use crate::upgrade_hosts::{Standing, Upgrades};
use crate::upgrade_self::{Here, OWN};

/// Hosts on one page, and entries of the audit log.
const HOSTS: usize = 100;
pub const ENTRIES: u32 = 100;
/// Resources of one run, on the page of a host and in the list of changes.
const RESOURCES: usize = 50;
const RESOURCES_IN_LIST: usize = 8;
/// Versions of one module.
const VERSIONS: usize = 20;
/// Lines of facts. A host can send any number.
const FACTS: usize = 3000;

pub struct Problem<'a> {
    pub title: &'static str,
    pub text: &'a str,
}

/// The script of the menu. [`super::guard`] allows this text, and no other.
pub const MENU: &str = include_str!("menu.js");
pub const STYLE: &str = include_str!("style.css");
pub const HOSTS_JS: &str = include_str!("hosts.js");
pub const LOGBOOK_JS: &str = include_str!("logbook.js");

/// In the address of a file, so that browsers get it anew when it changed.
static STYLE_HASH: LazyLock<String> = LazyLock::new(|| short_hash(STYLE));
static HOSTS_JS_HASH: LazyLock<String> = LazyLock::new(|| short_hash(HOSTS_JS));
static LOGBOOK_JS_HASH: LazyLock<String> = LazyLock::new(|| short_hash(LOGBOOK_JS));

fn short_hash(text: &str) -> String {
    hex::encode(&digest(&SHA256, text.as_bytes()).as_ref()[..6])
}

/// The start of every page, up to its content.
fn head(title: &str, script: Html) -> Html {
    html!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{} - Caravel</title><link rel=\"icon\" href=\"/fixed/icon.svg\">\
         <link rel=\"stylesheet\" href=\"/fixed/style.css?{}\">{}</head>",
        title,
        *STYLE_HASH,
        script
    )
}

fn brand() -> Html {
    html!(
        "<a class=\"brand\" href=\"/\"><img src=\"/fixed/icon.svg\" alt=\"\"><span class=\"label\">Caravel</span></a>"
    )
}

/// A page for someone who is not signed in.
fn outside(title: &str, body: Html) -> Html {
    html!(
        "{}<body class=\"outside\"><main class=\"small\">{}<div class=\"card large\"><h1>{}</h1>{}</div></main></body></html>\n",
        head(title, Html::default()),
        brand(),
        title,
        body
    )
}

/// The entries of the menu.
#[derive(Clone, Copy, PartialEq)]
pub enum Section {
    Hosts,
    Changes,
    Waiting,
    Commands,
    Modules,
    Logbook,
    /// At the top right, and not among the others.
    Account,
    Server,
    Updates,
}

/// Each with its name, its address, and the lines of its icon.
const SECTIONS: [(Section, &str, &str, &str); 6] = [
    (
        Section::Hosts,
        "Hosts",
        "/",
        "M4 4h16v7H4zM4 13h16v7H4zM8 7.5h.01M8 16.5h.01",
    ),
    (
        Section::Changes,
        "Changes",
        "/changes",
        "M3 12h4l3-8 4 16 3-8h4",
    ),
    (
        Section::Waiting,
        "Requests",
        "/waiting",
        "M12 3a9 9 0 1 0 .01 0zM12 7v5l3 2",
    ),
    (
        Section::Commands,
        "Commands",
        "/commands",
        "M3 4h18v16H3zM7 9l3 3-3 3M12 15h5",
    ),
    (
        Section::Modules,
        "Modules",
        "/modules",
        "M12 3l8 4.5v9L12 21l-8-4.5v-9zM4 7.5l8 4.5 8-4.5M12 12v9",
    ),
    (
        Section::Logbook,
        "Logbook",
        "/audit",
        "M5 3h14v18H5zM9 3v18M12 8h4M12 12h4",
    ),
];
const SIDEBAR: &str = "M3 4h18v16H3zM9 4v16";

fn icon(lines: &str) -> Html {
    html!(
        "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><path d=\"{}\"/></svg>",
        lines
    )
}

/// A page for someone who is signed in, with the entry of the menu that it belongs to.
pub fn inside(user: &User, section: Section, title: &str, body: Html) -> Html {
    let entries: Html = (SECTIONS.iter())
        .filter(|(section, ..)| *section != Section::Logbook || user.may(Action::ReadAudit))
        .map(|(entry, name, address, lines)| {
            let current = match *entry == section {
                true => html!(" aria-current=\"page\""),
                false => Html::default(),
            };
            html!(
                "<a href=\"{}\" title=\"{}\"{}>{}<span class=\"label\">{}</span></a>",
                address,
                name,
                current,
                icon(lines),
                name
            )
        })
        .collect();
    // Our own text, which is no HTML and must not be escaped.
    let script = Html::made(format!("<script>{MENU}</script>"));
    let info = match user.may(Action::SeeServer) {
        true => html!("<a href=\"/server\">Server info</a>"),
        false => Html::default(),
    };
    let updates = match user.may(Action::UpgradeServer) {
        true => html!(
            "<form method=\"post\" action=\"/updates/check\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
             <button>Check for updates</button></form>",
            user.form
        ),
        false => Html::default(),
    };
    let admin = match user.may(Action::SeeServer) || user.may(Action::UpgradeServer) {
        true => html!(
            "<details class=\"drop\"><summary>Admin</summary><div>{}{}</div></details>",
            info,
            updates
        ),
        false => Html::default(),
    };
    html!(
        "{}<body class=\"inside\"><header>{}\
         <button id=\"menu\" type=\"button\" aria-controls=\"entries\" aria-label=\"Menu\" title=\"Menu\">{}</button>\
         <div id=\"entries\"><nav>{}</nav></div></header>\
         <main><div class=\"top\"><h1>{}</h1><div class=\"beside\">\
         <a class=\"button\" href=\"{}\" target=\"_blank\" rel=\"noopener noreferrer\">Docs</a><a class=\"button who\" href=\"/account\">{}</a>{}</div></div>{}</main></body></html>\n",
        head(title, script),
        brand(),
        icon(SIDEBAR),
        entries,
        title,
        book(),
        user.name,
        admin,
        body
    )
}

/// The documentation of this version. The website keeps each release at an address of its own.
fn book() -> String {
    format!("{BOOK}v{OWN}/server/introduction/")
}

pub fn problem(problem: &Problem) -> Html {
    let body = html!(
        "<p>{}</p><p><a href=\"/\">Back to port</a></p>",
        problem.text
    );
    outside(problem.title, body)
}

fn wrong(text: Option<&str>) -> Html {
    text.map(|text| html!("<p class=\"bad\" role=\"alert\">{}</p>", text))
        .unwrap_or_default()
}

pub fn sign_in(provider: Option<&Provider>, problem: Option<&str>) -> Html {
    let provider = provider.map(|provider| {
        html!(
            "<a class=\"button primary\" href=\"/sign-in/oidc\">Sign in with {}</a><p class=\"or soft\">or with a password</p>",
            provider.name()
        )
    });
    let body = html!(
        "{}{}<form method=\"post\" action=\"/sign-in\">\
         <label>Name <input name=\"name\" autocomplete=\"username\" autocapitalize=\"none\" required autofocus></label>\
         <label>Password <input name=\"password\" type=\"password\" autocomplete=\"current-password\" required></label>\
         <button class=\"primary\">Come aboard</button></form>",
        wrong(problem),
        provider.unwrap_or_default()
    );
    outside("Sign in", body)
}

/// The browser goes on by itself.
pub fn signed_in() -> Html {
    let body = html!("<p><a href=\"/\">Come aboard</a></p>");
    outside("Signed in", body)
}

pub fn idle() -> Html {
    let body = html!(
        "<p>This page was not used for a while. You are still signed in.</p><p><a href=\"/\">Back to the hosts</a></p>"
    );
    outside("Still aboard", body)
}

/// The form goes to the address that it is on, which has the link in it.
pub fn welcome(name: &str, problem: Option<&str>) -> Html {
    let body = html!(
        "{}<p>Choose a password for <strong>{}</strong>, of at least {} characters. A few words make a good one.</p>\
         <form method=\"post\"><label>Name <input name=\"username\" autocomplete=\"username\" value=\"{}\" readonly></label>\
         <label>Password <input name=\"password\" type=\"password\" autocomplete=\"new-password\" required autofocus></label>\
         <label>The same again <input name=\"again\" type=\"password\" autocomplete=\"new-password\" required></label>\
         <button class=\"primary\">Set the password</button></form>",
        wrong(problem),
        name,
        SHORTEST,
        name
    );
    outside("Welcome aboard", body)
}

fn is_failed(host: &Host) -> bool {
    host.last_run
        .as_ref()
        .is_some_and(|run| run.status == Status::Failed)
}

fn is_online(host: &Host) -> bool {
    host.online == Some(true)
}

/// With the class that gives it its color.
fn state(host: &Host) -> (&'static str, &'static str) {
    match host.state {
        State::Waiting => return ("warn", "waiting"),
        State::Refused => return ("soft", "refused"),
        State::Managed => {}
    }
    match (is_failed(host), !is_online(host), &host.last_run) {
        (true, _, _) => ("bad", "failed"),
        (_, true, _) => ("warn", "offline"),
        (_, _, None) => ("soft", "no report yet"),
        _ => ("good", "ok"),
    }
}

fn state_html(host: &Host) -> Html {
    let (color, text) = state(host);
    html!("<span class=\"{}\">{}</span>", color, text)
}

/// A part of an address, after `?`.
pub fn query(search: &Search, page: usize) -> String {
    let pairs = [
        ("q", search.q.as_str()),
        ("show", &search.show),
        ("page", &page.to_string()),
    ];
    serde_urlencoded::to_string(pairs).unwrap_or_default()
}

/// A host in the list, for `hosts.js`.
#[derive(Serialize)]
pub struct Row {
    name: String,
    id: String,
    state: Word,
    run: String,
    system: String,
    version: String,
    seen: String,
    online: bool,
    offline: bool,
    failed: bool,
    upgrade: Offer,
}

/// A word, and the class that gives it its color.
#[derive(Serialize)]
struct Word {
    color: &'static str,
    text: &'static str,
}

/// The same as [`upgrade`] shows.
#[derive(Serialize, Default)]
struct Offer {
    state: &'static str,
    command: Option<String>,
    version: Option<String>,
}

/// All hosts that have joined, those with a problem first.
pub fn rows(user: &User, hosts: &[Host], upgrades: &Upgrades) -> Vec<Row> {
    let mut hosts: Vec<&Host> = (hosts.iter())
        .filter(|h| h.state == State::Managed)
        .collect();
    hosts.sort_by_key(|h| (!is_failed(h), is_online(h)));
    let may = |version: Version| user.may(Action::RunCommands).then(|| version.to_string());
    let offer = |host: &Host| match upgrades.of(host) {
        Standing::Fine => Offer::default(),
        Standing::Going(id) => Offer {
            state: "going",
            command: Some(id.as_str().into()),
            version: None,
        },
        Standing::Offered(version) => Offer {
            state: "offered",
            command: None,
            version: may(version),
        },
        Standing::Failed(id, version) => Offer {
            state: "failed",
            command: Some(id.as_str().into()),
            version: may(version),
        },
    };
    // Hidden characters are written out, as `html!` does it.
    let or = |text: Option<&str>| plain(text.unwrap_or("-"), 200);
    let row = |h: &&Host| {
        let (color, text) = state(h);
        Row {
            name: h.name.clone(),
            id: h.id.clone(),
            state: Word { color, text },
            run: h.last_run.as_ref().map_or("-".into(), describe),
            system: or(h.system.as_deref()),
            version: or(h.version.as_deref()),
            seen: seen(h),
            online: is_online(h),
            offline: !is_online(h),
            failed: is_failed(h),
            upgrade: offer(h),
        }
    };
    hosts.iter().map(row).collect()
}

/// `found` are those that an expression is true for, or what is wrong with it. None for a text.
pub fn hosts(
    user: &User,
    mut hosts: Vec<Host>,
    search: &Search,
    found: Option<Result<HashSet<String>, String>>,
    upgrades: &Upgrades,
    commands: &Commands,
) -> anyhow::Result<Html> {
    let waiting = hosts.iter().filter(|h| h.state == State::Waiting).count();
    hosts.retain(|h| h.state == State::Managed);
    let count = |what: fn(&Host) -> bool| hosts.iter().filter(|h| what(h)).count();
    let (all, online) = (hosts.len(), count(is_online));
    let failed = count(is_failed);
    let counted = |show: &str, number: usize, name: &str| {
        let current = match search.show == show {
            true => html!(" aria-current=\"true\""),
            false => Html::default(),
        };
        // An address of its own for all of them, without the search.
        let to = match show {
            "" => "/".to_string(),
            _ => format!("/?show={show}"),
        };
        html!(
            "<a href=\"{}\"{}><b>{}</b> {}</a>",
            to,
            current,
            number,
            name
        )
    };
    // `hosts.js` replaces what is in it with a list that is filtered while somebody types.
    let whole = |list: Html| {
        let script = match all {
            0 => Html::default(),
            _ => html!(
                "<script type=\"module\" src=\"/fixed/hosts.js?{}\"></script>",
                *HOSTS_JS_HASH
            ),
        };
        html!(
            "<div id=\"hosts\" data-show=\"{}\" data-waiting=\"{}\">{}</div>{}",
            search.show,
            waiting,
            list,
            script
        )
    };
    match search.show.as_str() {
        "online" => hosts.retain(is_online),
        "offline" => hosts.retain(|h| !is_online(h)),
        "failed" => hosts.retain(is_failed),
        _ => {}
    }
    hosts.sort_by_key(|h| (!is_failed(h), is_online(h)));
    let problem = match found {
        // What fits best comes first.
        None if !search.q.trim().is_empty() => {
            let fit = |h: &Host| find::fit(&h.name, h.system.as_deref(), &search.q);
            hosts.retain(|h| fit(h).is_some());
            hosts.sort_by_key(fit);
            None
        }
        None => None,
        Some(Ok(found)) => {
            hosts.retain(|h| found.contains(&h.name));
            None
        }
        Some(Err(why)) => {
            hosts.clear();
            Some(why)
        }
    };
    let names: Vec<&str> = hosts.iter().map(|h| h.name.as_str()).collect();
    let actions = match user.may(Action::RunCommands) && !names.is_empty() {
        true => html!(
            "<details class=\"drop actions\"><summary>Actions</summary><div><form method=\"post\" action=\"/commands/begin\">\
             <input type=\"hidden\" name=\"token\" value=\"{}\"><input type=\"hidden\" name=\"hosts\" value=\"{}\">\
             <button>Run a command on {}</button></form></div></details>",
            user.form,
            match names.len() == all {
                true => "*".to_string(),
                false => names.join(","),
            },
            match names.len() {
                1 => "1 host".to_string(),
                many => format!("{many} hosts"),
            }
        ),
        false => Html::default(),
    };
    let summary = html!(
        "<div class=\"finder\"><form><input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"Name, system, or os.name == &quot;Debian&quot;\" \
         aria-label=\"Search hosts\"><input type=\"hidden\" name=\"show\" value=\"{}\"><button>Search</button></form>\
         <p>{}{}{}{}<a href=\"/waiting\"><b>{}</b> requests</a></p>{}</div>",
        search.q,
        search.show,
        counted("", all, "hosts"),
        counted("online", online, "online"),
        counted("offline", all - online, "offline"),
        counted("failed", failed, "failed"),
        waiting,
        actions
    );
    if hosts.is_empty() {
        let text = match all {
            0 => "No host has come aboard yet.",
            _ => "No host on the horizon fits this.",
        };
        let text = problem.as_deref().unwrap_or(text);
        let body = html!(
            "{}{}",
            whole(html!("{}<p class=\"soft\">{}</p>", summary, text)),
            install(user, commands, upgrades)
        );
        return Ok(inside(user, Section::Hosts, "Hosts", body));
    }
    let pages = hosts.len().div_ceil(HOSTS);
    let page = search.page.clamp(1, pages);
    let back = query(search, page);
    let rows: Html = (hosts.iter().skip((page - 1) * HOSTS).take(HOSTS))
        .map(|h| {
            let upgrade = upgrade(user, h, upgrades, &back)?;
            Ok(html!(
                "<tr><th><a href=\"/hosts/{}\">{}</a></th><td>{}</td><td>{}</td><td>{}</td><td>{}{}</td><td>{}</td></tr>",
                h.name,
                h.name,
                state_html(h),
                h.last_run.as_ref().map_or("-".into(), describe),
                h.system.as_deref().unwrap_or("-"),
                h.version.as_deref().unwrap_or("-"),
                upgrade,
                seen(h)
            ))
        })
        .collect::<anyhow::Result<_>>()?;
    let link = |to: usize, text: &str| html!(" <a href=\"/?{}\">{}</a>", query(search, to), text);
    let more = match pages {
        1 => Html::default(),
        _ => {
            let before = if page > 1 {
                link(page - 1, "Previous")
            } else {
                Html::default()
            };
            let after = if page < pages {
                link(page + 1, "Next")
            } else {
                Html::default()
            };
            html!("<p>Page {} of {}{}{}</p>", page, pages, before, after)
        }
    };
    let body = html!(
        "{}<div class=\"wide\"><table><thead><tr><th>Name</th><th>State</th><th>Last run</th><th>System</th>\
         <th>Caravel</th><th>Last seen</th></tr></thead><tbody>{}</tbody></table></div>{}",
        summary,
        rows,
        more
    );
    let install = install(user, commands, upgrades);
    Ok(inside(
        user,
        Section::Hosts,
        "Hosts",
        html!("{}{}", whole(body), install),
    ))
}

/// What there is to say beside the version of a host. `back` is the part of the address of the list, after `?`.
fn upgrade(user: &User, host: &Host, upgrades: &Upgrades, back: &str) -> anyhow::Result<Html> {
    let of = |id: &Id, text: &str| html!(" <a href=\"/commands/{}\">{}</a>", id.as_str(), text);
    let button = |version: Version, text: &str| -> anyhow::Result<Html> {
        if !user.may(Action::RunCommands) {
            return Ok(Html::default());
        }
        // The ID is that of the host on this page, as another one could get its name.
        Ok(html!(
            "<form class=\"upgrade\" method=\"post\" action=\"/hosts/{}/upgrade\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
             <input type=\"hidden\" name=\"key\" value=\"{}\"><input type=\"hidden\" name=\"id\" value=\"{}\">\
             <input type=\"hidden\" name=\"back\" value=\"{}\"><button>{} {}</button></form>",
            host.name,
            user.form,
            secret()?,
            host.id,
            back,
            text,
            version.to_string()
        ))
    };
    Ok(match upgrades.of(host) {
        Standing::Fine => Html::default(),
        Standing::Going(id) => of(&id, "upgrading"),
        Standing::Offered(version) => button(version, "Upgrade to")?,
        Standing::Failed(id, version) => html!(
            "<span class=\"bad\">{}</span>{}",
            of(&id, "upgrade failed"),
            button(version, "Try again with")?
        ),
    })
}

/// A state in a frame of its color, which is a class.
fn badge(color: &str, text: &str) -> Html {
    html!("<span class=\"badge {}\">{}</span>", color, text)
}

/// Names and values beside each other. Those that are long get more room.
pub fn tiles(tiles: Vec<(&str, Html)>) -> Html {
    let tiles: Html = (tiles.into_iter())
        .map(|(name, value)| html!("<div><dt>{}</dt><dd>{}</dd></div>", name, value))
        .collect();
    html!("<dl class=\"tiles\">{}</dl>", tiles)
}

/// One run, with what changed or failed in it. `host` is its name, in a list of several.
fn run(run: &Run, host: Option<&str>, most: usize) -> Html {
    let (color, state) = match run.status {
        Status::Failed => ("bad", "failed"),
        Status::Changed => ("good", "changed"),
        Status::WouldChange => ("busy", "would change"),
        _ => ("off", "unchanged"),
    };
    let host = host.map(|h| html!("<strong><a href=\"/hosts/{}\">{}</a></strong>", h, h));
    let line = html!(
        "{}{}<span>{}</span><span class=\"soft\">{}</span><span class=\"soft when\">{}</span>",
        host.unwrap_or_default(),
        badge(color, state),
        counted(run),
        run.manifest.as_deref().unwrap_or_default(),
        readable(run.finished_at)
    );
    let error = run
        .error
        .as_deref()
        .map(|e| html!("<p class=\"bad\">{}</p>", plain(e, 2000)));
    let resources = run.resources.as_ref().and_then(Value::as_array);
    let list = resources.map(Vec::as_slice).unwrap_or_default();
    if error.is_none() && list.is_empty() {
        return html!("<div class=\"result run\">{}</div>", line);
    }
    let lines: Html = (list.iter().take(most))
        .map(|resource| {
            let text = |key: &str| resource[key].as_str().unwrap_or("?");
            let status = text("status").replace('_', " ");
            let class = match status.as_str() {
                "failed" => "bad",
                "changed" => "good",
                _ => "soft",
            };
            let (kind, name) = (plain(text("type"), 100), plain(text("name"), 300));
            // Why the run failed is above.
            let error = resource["error"].as_str().filter(|_| run.error.is_none());
            let error = error.map(|e| html!("<span class=\"bad\">{}</span>", plain(e, 500)));
            html!(
                "<li><span class=\"{}\">{}</span> <span>{}</span> <code>{}</code>{}</li>",
                class,
                plain(&status, 30),
                kind,
                name,
                error.unwrap_or_default()
            )
        })
        .collect();
    let more = match list.len() > most {
        true => html!("<p class=\"soft\">and {} more</p>", list.len() - most),
        false => Html::default(),
    };
    html!(
        "<details class=\"result run\" open><summary>{}</summary><div>{}<ul class=\"resources\">{}</ul>{}</div></details>",
        line,
        error.unwrap_or_default(),
        lines,
        more
    )
}

pub fn host(
    user: &User,
    host: &Host,
    others: usize,
    runs: &[Run],
    commands: Html,
    facts: &Value,
    upgrades: &Upgrades,
) -> anyhow::Result<Html> {
    let since = match host.joined_at {
        Some(joined) => with_date(joined),
        None => format!("not yet, asked {}", with_date(host.asked_at)),
    };
    let about = tiles(vec![
        ("System", html!("{}", host.system.as_deref().unwrap_or("-"))),
        (
            "Caravel",
            html!(
                "{}{}",
                host.version.as_deref().unwrap_or("-"),
                upgrade(user, host, upgrades, "")?
            ),
        ),
        ("Last seen", html!("{}", seen(host))),
        ("Joined", html!("{}, from {}", since, host.address)),
        ("Fingerprint", html!("<code>{}</code>", host.fingerprint)),
        ("ID", html!("<code>{}</code>", host.id)),
    ]);
    let others = match others {
        0 => Html::default(),
        _ => html!(
            "<p class=\"warn\">Another host <a href=\"/waiting\">waits</a> under this name.</p>"
        ),
    };
    let runs = match runs.is_empty() {
        true => html!("<p class=\"soft\">No report yet.</p>"),
        false => {
            let runs: Html = runs.iter().map(|r| run(r, None, RESOURCES)).collect();
            html!("<div class=\"results\">{}</div>", runs)
        }
    };
    let (color, state) = state(host);
    // The button is only for those who may run commands.
    let command = match user.may(Action::RunCommands) && host.state == State::Managed {
        true => html!(
            "<div class=\"beside\"><a class=\"button\" href=\"/commands?hosts={}\">Run a command</a></div>",
            host.name
        ),
        false => Html::default(),
    };
    let body = html!(
        "<div class=\"finder\">{}{}</div>{}{}<h2>Last runs</h2>{}{}<h2>Facts</h2>{}",
        badge(color, state),
        command,
        others,
        about,
        runs,
        commands,
        facts_of(facts)
    );
    Ok(inside(user, Section::Hosts, &host.name, body))
}

/// Every top-level fact can be opened, and has one line for each value in it.
fn facts_of(facts: &Value) -> Html {
    let mut left = FACTS;
    let table = |lines: Vec<(String, String)>| -> Html {
        let rows: Html = (lines.iter())
            .map(|(path, value)| {
                html!(
                    "<tr><th class=\"code\">{}</th><td class=\"code\">{}</td></tr>",
                    path,
                    value
                )
            })
            .collect();
        html!("<table><tbody>{}</tbody></table>", rows)
    };
    let all = facts.as_object();
    let list: Html = (all.into_iter().flatten())
        .map(|(name, value)| {
            let mut lines = vec![];
            flatten(String::new(), value, &mut lines, &mut left);
            html!(
                "<details><summary>{}</summary>{}</details>",
                plain(name, 100),
                table(lines)
            )
        })
        .take(500)
        .collect();
    let more = match left {
        0 => html!("<p class=\"soft\">There are more facts than this page shows.</p>"),
        _ => Html::default(),
    };
    html!("<div class=\"group\">{}</div>{}", list, more)
}

fn flatten(path: String, value: &Value, lines: &mut Vec<(String, String)>, left: &mut usize) {
    if *left == 0 {
        return;
    }
    let below = |key: &str| match path.is_empty() {
        true => plain(key, 100),
        false => plain(&format!("{path}.{}", plain(key, 100)), 300),
    };
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, value) in map {
                flatten(below(key), value, lines, left);
            }
        }
        Value::Array(list) if !list.is_empty() => {
            for (n, value) in list.iter().enumerate() {
                flatten(below(&(n + 1).to_string()), value, lines, left);
            }
        }
        value => {
            *left -= 1;
            let text = match value {
                Value::String(text) => plain(text, 1000),
                Value::Null => "-".into(),
                other => other.to_string(),
            };
            lines.push((path, text));
        }
    }
}

pub fn changes(user: &User, runs: &[(String, Run)]) -> Html {
    let list: Html = (runs.iter())
        .map(|(host, r)| run(r, Some(host), RESOURCES_IN_LIST))
        .collect();
    let body = match runs.is_empty() {
        true => html!("<p class=\"soft\">Calm seas: nothing has changed or failed.</p>"),
        false => html!(
            "<p class=\"soft\">Runs that changed something or failed, the newest first.</p><div class=\"results named\">{}</div>",
            list
        ),
    };
    inside(user, Section::Changes, "Changes", body)
}

pub fn waiting(user: &User, hosts: &[Host]) -> Html {
    let hosts: Vec<&Host> = hosts.iter().filter(|h| h.state != State::Managed).collect();
    let list: Html = (hosts.iter().take(200))
        .map(|h| {
            let taken = match h.replaces {
                true => html!("<p class=\"warn\">A host with this name has joined already. Approving this one replaces it, and the old one is out at once.</p>"),
                false => Html::default(),
            };
            let form = |action: &str, more: Html, class: &str, text: &str| {
                html!(
                    "<form method=\"post\" action=\"/waiting/{}/{}\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
                     <input type=\"hidden\" name=\"fingerprint\" value=\"{}\">{}<button class=\"{}\">{}</button></form>",
                    h.number, action, user.form, h.fingerprint, more, class, text
                )
            };
            let compared = html!("<label><input type=\"checkbox\" name=\"compared\" value=\"yes\" required> The host shows this fingerprint</label> ");
            let forms = match (user.may(Action::AdmitHost), h.state) {
                (false, _) => Html::default(),
                (true, State::Refused) => form("approve", compared, "primary", "Approve"),
                (true, _) => html!("{}{}", form("approve", compared, "primary", "Approve"), form("refuse", Html::default(), "", "Refuse")),
            };
            html!(
                "<li><div><strong>{}</strong> {} <span class=\"soft\">from {}, since {}</span><p>Fingerprint <code>{}</code></p>{}</div>\
                 <div class=\"answer\">{}</div></li>",
                h.name, badge(state(h).0, state(h).1), h.address, readable(h.asked_at), h.fingerprint, taken, forms
            )
        })
        .collect();
    let body = match hosts.is_empty() {
        true => html!("<p class=\"soft\">No host waits outside the harbor.</p>"),
        false => html!(
            "<p class=\"soft\">These hosts ask to join. <code>caravel agent status</code> on the host shows its fingerprint. \
             Approve it only if it is the same.</p><ul class=\"requests\">{}</ul>",
            list
        ),
    };
    inside(user, Section::Waiting, "Join requests", body)
}

/// The modules that the server keeps, with what `caravel-server modules` says. Nothing can be changed here.
pub fn modules(user: &User, versions: &[Kept], followed: &[Followed], used: u64) -> Html {
    let mut names: Vec<&str> = versions.iter().map(|k| k.module.name.as_str()).collect();
    names.extend(followed.iter().map(|f| f.name.as_str()));
    names.sort_unstable();
    names.dedup();
    let list: Html = (names.iter())
        .map(|name| {
            let follows: Html = (followed.iter().filter(|f| f.name == **name))
                .map(|f| {
                    let error: Html = (f.error.iter())
                        .map(|e| html!("<p class=\"bad\">Not up to date: {}</p>", e))
                        .collect();
                    let checked = f.checked_at.map_or("never".into(), ago);
                    html!(
                        "<p class=\"soft\">Follows <code>{}</code>, looked at {}</p>{}",
                        f.git, checked, error
                    )
                })
                .collect();
            let of_name = versions.iter().filter(|k| k.module.name == **name);
            let rows: Html = (of_name.clone().take(VERSIONS)).map(version).collect();
            let more = match of_name.count().saturating_sub(VERSIONS) {
                0 => Html::default(),
                n => html!("<p class=\"soft\">And {} older ones.</p>", n),
            };
            let table = match versions.iter().any(|k| k.module.name == **name) {
                true => html!(
                    "<div class=\"wide\"><table class=\"versions\"><thead><tr><th>Version</th>\
                     <th>Published</th><th>By</th><th>Files</th><th>Last downloaded</th></tr></thead>\
                     <tbody>{}</tbody></table></div>",
                    rows
                ),
                false => html!("<p class=\"soft\">No version yet.</p>"),
            };
            html!("<h2>{}</h2>{}{}{}", name, follows, table, more)
        })
        .collect();
    let body = match names.is_empty() {
        true => html!("<p class=\"soft\">The hold is empty: this server keeps no modules.</p>"),
        false => html!(
            "<p class=\"soft\">{}, {} used.</p>{}",
            match names.len() {
                1 => "1 module".to_string(),
                n => format!("{n} modules"),
            },
            bytes(used),
            list
        ),
    };
    inside(user, Section::Modules, "Modules", body)
}

/// What a look for updates found.
pub struct Found {
    /// The version of the server that is newer than this one.
    pub newer: Option<String>,
    /// The newest version of Caravel that hosts can get here.
    pub hosts: Option<String>,
    /// Why the packages for hosts could not be had.
    pub problem: Option<String>,
}

pub fn updates(user: &User, here: &Here, found: Option<&Found>) -> Html {
    let button = |address: &str, text: &str| {
        html!(
            "<form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"token\" value=\"{}\"><button class=\"primary\">{}</button></form>",
            address,
            user.form,
            text
        )
    };
    let (is_cut, is_going) = (here.was_interrupted(), here.going);
    let last = here.last.as_ref().filter(|last| last.is_over || is_cut && !is_going).map(|last| {
        let how = match (&last.error, &last.to) {
            _ if is_cut => html!(
                "<span class=\"bad\">was interrupted</span>. <code>journalctl -u caravel-server-upgrade</code> has more."
            ),
            (Some(why), _) => html!("<span class=\"bad\">failed: {}</span>", why),
            (None, Some(to)) => html!("changed from {} to {}", last.from, to),
            (None, None) => html!("{} was the newest version", last.from),
        };
        html!(
            "<p class=\"soft\">Last upgrade, {}: {}</p>",
            with_date(last.began),
            how
        )
    });
    let state = match found {
        _ if here.going => html!(
            "<p>The server is being upgraded. It starts again at the end, and this page cannot be reached for a moment.</p>"
        ),
        None => button("/updates/check", "Check for updates"),
        Some(found) => {
            let server = match &found.newer {
                None => html!("<p>This is the newest version.</p>"),
                Some(newer) => {
                    let how = match here.possible {
                        true => {
                            button("/updates/server", &format!("Upgrade the server to {newer}"))
                        }
                        false => html!(
                            "<p>In a container, put the new version in <code>compose.yaml</code>, as \
                             <code>ghcr.io/caravel-io/caravel-server:{}</code>, and run:</p>\
                             <pre>docker compose pull server\ndocker compose up -d server</pre>\
                             <p>Elsewhere, install the package of the new version.</p>",
                            newer
                        ),
                    };
                    html!(
                        "<p><strong>Version {} is out.</strong> Save the server first, with <code>caravel-server backup FILE</code>.</p>{}",
                        newer,
                        how
                    )
                }
            };
            let hosts = match (&found.problem, &found.hosts) {
                (Some(why), _) => html!("<p class=\"bad\">No packages for hosts: {}</p>", why),
                (None, Some(version)) => html!(
                    "<p>Hosts can get version {} here. <a href=\"/\">The hosts</a> with an older one have a button.</p>",
                    version
                ),
                (None, None) => Html::default(),
            };
            html!("{}{}", server, hosts)
        }
    };
    let stuck = match here.is_stuck {
        true => html!(
            "<p class=\"bad\">An upgrade was asked for, and systemd did not start it. \
             <code>systemctl status caravel-server-upgrade.path caravel-server-upgrade.service</code> says why.</p>"
        ),
        false => Html::default(),
    };
    let body = html!(
        "<div class=\"card large\"><p>This server has version <strong>{}</strong>.</p>{}{}{}</div>",
        OWN,
        stuck,
        state,
        last.unwrap_or_default()
    );
    inside(user, Section::Updates, "Updates", body)
}

/// How to install Caravel on a new host, below the list of hosts.
pub fn install(user: &User, commands: &Commands, upgrades: &Upgrades) -> Html {
    if !user.may(Action::AdmitHost) {
        return Html::default();
    }
    let body = match upgrades.has_versions() {
        true => html!(
            "<p>This installs Caravel on a host, which then asks to join. With \
             <code>-s -- --psk-file FILE</code> at the end, it joins with the pre-shared key.</p><pre>{}</pre>\
             <p>To check first that the script is the one of this server:</p><pre>{}</pre>",
            commands.simple,
            commands.verified
        ),
        false => html!(
            "<p>This server has no version of Caravel for hosts yet. \"Check for updates\", in the menu Admin, gets the newest.</p>"
        ),
    };
    html!(
        "<details class=\"add\"><summary>Add a host</summary><div>{}</div></details>",
        body
    )
}

fn version(kept: &Kept) -> Html {
    let files: Html = (kept.module.files())
        .map(|(system, file)| {
            html!(
                "<div class=\"file\">{}, {} <code title=\"SHA-256 {}\">{}</code></div>",
                system.unwrap_or("code"),
                bytes(file.size),
                file.sha256,
                file.sha256
            )
        })
        .collect();
    let (files, fetched) = match kept.removed_at {
        Some(at) => (html!("removed {}", with_date(at)), "-".into()),
        None => (files, kept.fetched_at.map_or("never".into(), ago)),
    };
    html!(
        "<tr><th>{}</th><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
        kept.module.tag,
        with_date(kept.published_at),
        kept.published_by,
        files,
        fetched
    )
}

pub fn audit(user: &User, entries: &[Entry], q: &str, kind: Option<Kind>) -> Html {
    let address = |kind: Option<Kind>, before: Option<i64>| {
        let before = before.map(|before| before.to_string());
        let parts = [
            ("q", Some(q)),
            ("kind", kind.map(Kind::word)),
            ("before", before.as_deref()),
        ];
        let parts: Vec<_> = (parts.into_iter())
            .filter(|(_, value)| value.is_some_and(|v| !v.is_empty()))
            .collect();
        // Two texts can always be written.
        format!(
            "/audit?{}",
            serde_urlencoded::to_string(parts).unwrap_or_default()
        )
    };
    let kinds: Html = (std::iter::once(None).chain(Kind::ALL.map(Some)))
        .map(|this| {
            let current = match this == kind {
                true => html!(" aria-current=\"true\""),
                false => Html::default(),
            };
            let word = this.map_or("all", Kind::word);
            html!(
                "<a href=\"{}\"{}>{}</a>",
                address(this, None),
                current,
                word
            )
        })
        .collect();
    let rows: Html = (entries.iter())
        .map(|e| {
            // An entry about a command has nothing but its ID, or begins with it.
            let detail = match Id::parse(&e.detail) {
                Ok(id) => html!(
                    "<a href=\"/commands/{}\" title=\"{}\">{}</a>",
                    id.as_str(),
                    id.as_str(),
                    id.short()
                ),
                Err(_) => html!("{}", e.detail),
            };
            html!(
                "<tr><td class=\"whole\">{}</td><td class=\"whole\">{}</td><td>{}</td><td>{} {}</td><td>{}</td></tr>",
                with_date(e.at),
                e.who,
                e.way,
                e.action,
                e.target,
                detail
            )
        })
        .collect();
    let older = match entries.last() {
        Some(last) if entries.len() == ENTRIES as usize => {
            html!(
                "<p><a href=\"{}\">Older</a></p>",
                address(kind, Some(last.number))
            )
        }
        _ => Html::default(),
    };
    let list = match entries.is_empty() {
        true => html!("<p class=\"soft\">No entry fits this.</p>"),
        false => html!(
            "<div class=\"wide\"><table><thead><tr><th>When</th><th>Who</th><th>How</th><th>What</th><th>Details</th></tr></thead>\
             <tbody>{}</tbody></table></div>{}",
            rows,
            older
        ),
    };
    let body = html!(
        "<div class=\"finder\"><form class=\"log\"><input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"Name, action or host\" \
         aria-label=\"Search the logbook\"><input type=\"hidden\" name=\"kind\" value=\"{}\"><button>Search</button></form>\
         <p id=\"kinds\">{}</p></div><div id=\"log\">{}</div>\
         <script type=\"module\" src=\"/fixed/logbook.js?{}\"></script>",
        q,
        kind.map_or("", Kind::word),
        kinds,
        list,
        *LOGBOOK_JS_HASH
    );
    inside(user, Section::Logbook, "Logbook", body)
}

#[cfg(test)]
mod tests {
    /// WCAG asks for 4.5 for text of this size.
    #[test]
    fn the_colors_can_be_read() {
        let css = include_str!("style.css");
        let light = |hex: &str| -> f64 {
            let part = |at: usize| {
                let c = f64::from(u8::from_str_radix(&hex[at..at + 2], 16).unwrap()) / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * part(1) + 0.7152 * part(3) + 0.0722 * part(5)
        };
        let themes: Vec<&str> = css.split("--back: ").skip(1).take(2).collect();
        assert_eq!(themes.len(), 2);
        for theme in themes {
            let theme = format!("--back: {theme}");
            let color = |name: &str| {
                let (_, rest) = theme.split_once(&format!("--{name}: ")).unwrap();
                light(&rest[..7])
            };
            for text in [
                "text", "soft", "teal", "blue", "gold", "good", "bad", "warn",
            ] {
                for back in ["back", "card", "raised"] {
                    let (a, b) = (color(text), color(back));
                    let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(contrast >= 4.5, "{text} on {back}: {contrast:.1}");
                }
            }
        }
    }
}
