//! The page of the person who is signed in, and the one about the server.

use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use axum::extract::{Extension, Form, State};
use axum::response::{IntoResponse as _, Redirect};
use caravel_protocol::messages::Fingerprint;
use caravel_protocol::time::{short, with_date};
use nix::sys::statvfs::statvfs;
use serde::Deserialize;
use time::OffsetDateTime;

use super::html::{Html, html};
use super::pages::{Section, inside};
use super::{Answer, Shared, User, WithForm, page};
use crate::accounts::name;
use crate::ca::Ca;
use crate::db::{OpenSession, State as HostState, Token, has_no_end};
use crate::http::work;
use crate::rights::{Action, Rights};
use crate::settings::Settings;
use crate::text::{ago, bytes};
use crate::tokens::{self, Made, NewToken};

/// What does not change while the server runs.
pub struct About {
    settings: Settings,
    ca: Fingerprint,
    ca_until: OffsetDateTime,
    started: OffsetDateTime,
}

impl About {
    pub fn new(settings: &Settings, ca: &Ca) -> Result<Self> {
        Ok(Self {
            settings: settings.clone(),
            ca: ca.fingerprint(),
            ca_until: ca.valid_until()?,
            started: OffsetDateTime::now_utc(),
        })
    }
}

/// Rows with a name and a value each.
fn list(rows: Vec<(&str, Html)>) -> Html {
    let rows: Html = (rows.into_iter())
        .map(|(name, value)| html!("<tr><th>{}</th><td>{}</td></tr>", name, value))
        .collect();
    html!(
        "<div class=\"wide\"><table class=\"facts\"><tbody>{}</tbody></table></div>",
        rows
    )
}

pub async fn account(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    show(app, user, None, NewForm::new()).await
}

/// How long a new token can work, for [`tokens::lifetime`], and the words for it.
const LIFETIMES: [(&str, &str); 7] = [
    ("1h", "1 hour"),
    ("1d", "1 day"),
    ("10d", "10 days"),
    ("30d", "30 days"),
    ("90d", "90 days"),
    ("365d", "1 year"),
    ("forever", "No end"),
];

/// What a form for a new token says. A right counts if its box is checked, and then for all that the patterns fit, which are as in
/// `caravel-server tokens add`. Without a pattern, it is for everything.
#[derive(Deserialize)]
#[serde(default)]
pub struct NewForm {
    name: String,
    time: String,
    may_read: Option<String>,
    facts: String,
    may_run: Option<String>,
    command: String,
    may_publish: Option<String>,
    publish: String,
}

/// What a browser sends has only the boxes that are checked, so this is nothing.
impl Default for NewForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            time: "30d".into(),
            may_read: None,
            facts: "*".into(),
            may_run: None,
            command: "*".into(),
            may_publish: None,
            publish: "*".into(),
        }
    }
}

impl NewForm {
    /// The form before anybody changed it. What can do harm is not chosen.
    fn new() -> Self {
        Self {
            may_read: Some("on".into()),
            ..Self::default()
        }
    }

    fn read(&self) -> Result<(String, Rights, Duration)> {
        let mut rights = Rights::default();
        for (action, may, scopes) in [
            (Action::ReadFacts, &self.may_read, &self.facts),
            (Action::PublishModule, &self.may_publish, &self.publish),
            (Action::RunCommands, &self.may_run, &self.command),
        ] {
            if may.is_none() {
                continue;
            }
            let scopes = scopes.split(',').map(str::trim).filter(|s| !s.is_empty());
            let scopes: Vec<_> = scopes.map(String::from).collect();
            match scopes.is_empty() {
                true => rights.allow(action, &["*".into()])?,
                false => rights.allow(action, &scopes)?,
            }
        }
        Ok((name(&self.name)?, rights, tokens::lifetime(&self.time)?))
    }
}

/// Make a token for whoever is signed in, and nobody else.
pub async fn add_token(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Form(form): Form<NewForm>,
) -> Answer {
    let (shared, by, owner) = (app.clone(), user.by(), user.name.clone());
    let (made, form) = work(move || {
        let (name, rights, time) = match form.read() {
            Ok(read) => read,
            Err(e) => return Ok((Err(format!("{e:#}")), form)),
        };
        let new = NewToken {
            owner: &owner,
            name: &name,
            rights: &rights,
            time: Some(time),
        };
        let made = tokens::make(&shared.db, shared.about.ca, &by, &new)?;
        let form = if made.is_ok() { NewForm::new() } else { form };
        Ok((made, form))
    })
    .await?;
    show(app, user, Some(made), form).await
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
}

pub async fn remove_token(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Form(Named { name }): Form<Named>,
) -> Answer {
    work(move || app.db.remove_token(&user.by(), &user.name, &name)).await?;
    Ok(Redirect::to("/account").into_response())
}

/// `made` is what became of a new token just now.
async fn show(
    app: Shared,
    user: User,
    made: Option<Result<Made, String>>,
    form: NewForm,
) -> Answer {
    let html = work(move || {
        let account = app.db.admins()?.into_iter().find(|a| a.name == user.name);
        let sessions = app.db.sessions_of(&user.name, app.limits)?;
        let mut tokens = app.db.tokens()?;
        tokens.retain(|token| token.owner == user.name);
        let provider = app.provider.as_ref().map_or("the provider", |p| p.name());
        let how = match account.is_some_and(|a| a.oidc) {
            true => html!("through {}", provider),
            false => html!("with a password"),
        };
        let tokens = html!(
            "<h2>Access tokens</h2><p class=\"soft\">For <code>caravel validate</code>, <code>caravel command</code> and \
             <code>caravel module publish</code> on another computer. A token goes with your account.</p>{}{}{}",
            made.as_ref().map(news).unwrap_or_default(),
            all_tokens(&tokens, Some(&user)),
            token_form(&user, &form)
        );
        Ok(account_page(&user, how, &sessions, tokens))
    });
    Ok((Extension(WithForm), page(html.await?)).into_response())
}

fn news(made: &Result<Made, String>) -> Html {
    match made {
        Ok(made) => html!(
            "<div class=\"card\"><p>The new token, which is only shown now. It works {}.</p><pre class=\"shell\">{}</pre>\
             <p class=\"soft\">It belongs in <code>~/.config/caravel/token</code> with mode <code>0600</code>, or in the secrets of the CI.</p></div>",
            tokens::how_long(made.until),
            made.text
        ),
        Err(why) => html!("<p class=\"bad\" role=\"alert\">{}</p>", why),
    }
}

fn token_form(user: &User, form: &NewForm) -> Html {
    // A box, what it allows, the command that needs it, and a field for which hosts or modules.
    let right = |(box_name, may): (&str, &Option<String>),
                 what,
                 command,
                 of,
                 (name, value): (&str, &str)| {
        let checked = match may {
            Some(_) => html!(" checked"),
            None => Html::default(),
        };
        html!(
            "<div class=\"right\"><label><input type=\"checkbox\" name=\"{}\"{}><span>{}<small>for <code>{}</code></small></span></label>\
             <label class=\"scope\"><span>{}</span><input name=\"{}\" value=\"{}\" autocapitalize=\"none\" spellcheck=\"false\" autocomplete=\"off\"></label></div>",
            box_name,
            checked,
            what,
            command,
            of,
            name,
            value
        )
    };
    let more = match user.may(Action::RunCommands) {
        true => html!(
            "{}{}",
            right(
                ("may_run", &form.may_run),
                "Run commands as root",
                "caravel command",
                "On hosts",
                ("command", &form.command)
            ),
            right(
                ("may_publish", &form.may_publish),
                "Publish modules",
                "caravel module publish",
                "Modules",
                ("publish", &form.publish)
            )
        ),
        false => Html::default(),
    };
    let times: Html = (LIFETIMES.iter())
        .map(|(time, words)| {
            let chosen = match *time == form.time {
                true => html!(" selected"),
                false => Html::default(),
            };
            html!("<option value=\"{}\"{}>{}</option>", *time, chosen, *words)
        })
        .collect();
    let open = match form.name.is_empty() {
        true => Html::default(),
        false => html!(" open"),
    };
    html!(
        "<details class=\"add\"{}><summary>New token</summary><div><form method=\"post\" action=\"/account/tokens/add\" class=\"token\">\
         <input type=\"hidden\" name=\"token\" value=\"{}\">\
         <label><span>Name</span><input name=\"name\" value=\"{}\" placeholder=\"laptop\" required autocapitalize=\"none\" spellcheck=\"false\" autocomplete=\"off\"></label>\
         <label><span>Works for</span><select name=\"time\">{}</select></label>\
         <fieldset><legend>It may</legend>{}{}</fieldset>\
         <p class=\"soft\"><code>*</code> means all. For some of them, write names or patterns, such as <code>web*, db1</code>.</p>\
         <button class=\"primary\">Make it</button></form></div></details>",
        open,
        user.form,
        form.name,
        times,
        right(
            ("may_read", &form.may_read),
            "Read the facts of hosts",
            "caravel validate",
            "On hosts",
            ("facts", &form.facts)
        ),
        more
    )
}

fn account_page(user: &User, how: Html, sessions: &[OpenSession], tokens: Html) -> Html {
    let form = |address: &str, text: &str| {
        html!(
            "<form method=\"post\" action=\"{}\"><input type=\"hidden\" name=\"token\" value=\"{}\"><button>{}</button></form>",
            address,
            user.form,
            text
        )
    };
    let role = match user.may(Action::RunCommands) {
        true => "admin",
        false => "viewer",
    };
    let rows: Html = (sessions.iter())
        .map(|session| {
            let this = match session.token == user.session {
                true => "this one",
                false => "",
            };
            html!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                with_date(session.began_at),
                ago(session.seen_at),
                this
            )
        })
        .collect();
    let others = match sessions.len() > 1 {
        true => form("/account/sign-out-others", "Sign out everywhere else"),
        false => Html::default(),
    };
    let body = html!(
        "<div class=\"finder\"><p class=\"soft\">{}, signs in {}</p><div class=\"beside\">{}</div></div>{}\
         <h2>Sessions</h2><div class=\"wide\"><table class=\"sessions\"><thead><tr><th>Signed in</th><th>Last used</th><th></th></tr></thead>\
         <tbody>{}</tbody></table></div>{}",
        role,
        how,
        form("/sign-out", "Sign out"),
        tokens,
        rows,
        others
    );
    inside(user, Section::Account, &user.name, body)
}

/// With a button to remove each, if they are those of this user. Otherwise with the account of each.
fn all_tokens(tokens: &[Token], own: Option<&User>) -> Html {
    let now = OffsetDateTime::now_utc();
    let rows: Html = (tokens.iter())
        .map(|token| {
            let until = match token.until > now {
                true if token.other_provider => html!(
                    "<span class=\"warn\">paused</span>: the account is from another provider than the one in the settings"
                ),
                true if token.paused => html!(
                    "<span class=\"warn\" title=\"The owner has to sign in again\">paused</span>"
                ),
                true if has_no_end(token.until) => html!("no end"),
                true => html!("{}", with_date(token.until)),
                false => html!("<span class=\"warn\">expired</span>"),
            };
            let last = match own {
                Some(user) => html!(
                    "<form method=\"post\" action=\"/account/tokens/remove\"><input type=\"hidden\" name=\"token\" value=\"{}\">\
                     <input type=\"hidden\" name=\"name\" value=\"{}\"><button>Remove</button></form>",
                    user.form,
                    token.name
                ),
                None => html!("{}", token.owner),
            };
            html!(
                "<tr><th>{}</th><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                token.name,
                token.rights.to_string(),
                with_date(token.made_at),
                until,
                token.used_at.map_or("never".into(), ago),
                last
            )
        })
        .collect();
    if tokens.is_empty() {
        return html!("<p class=\"soft\">There are none.</p>");
    }
    html!(
        "<div class=\"wide\"><table class=\"tokens\"><thead><tr><th>Name</th><th>May</th><th>Made</th><th>Until</th><th>Last used</th><th>{}</th></tr></thead>\
         <tbody>{}</tbody></table></div>",
        if own.is_some() { "" } else { "Account" },
        rows
    )
}

pub async fn sign_out_others(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
) -> Answer {
    work(move || app.db.sign_out_others(&user.by(), &user.session)).await?;
    Ok(Redirect::to("/account").into_response())
}

pub async fn server(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let html = work(move || {
        let About {
            settings,
            ca,
            ca_until,
            started,
        } = &app.about;
        let yes = |is: bool| if is { "yes" } else { "no" };
        let hosts = app.db.hosts()?;
        let joined = hosts
            .iter()
            .filter(|h| h.state == HostState::Managed)
            .count();
        let online = app.online.ids().len();
        let versions: Vec<String> = (app.db.releases()?.iter())
            .map(|r| r.version.clone())
            .collect();
        let versions = match versions.is_empty() {
            true => "none".to_string(),
            false => versions.join(", "),
        };
        let provider = app.provider.as_ref().map_or("none", |p| p.name());
        let oneself = short(settings.web.limits().session);
        let program = list(vec![
            ("Version", html!("{}", env!("CARGO_PKG_VERSION"))),
            (
                "Started",
                html!("{}, {}", with_date(*started), ago(*started)),
            ),
            ("System", html!("{}, {}", system(), std::env::consts::ARCH)),
            ("Versions for hosts", html!("{}", versions)),
        ]);
        let network = list(vec![
            ("Names", html!("{}", settings.names.join(", "))),
            ("Port for hosts", html!("{}", settings.port.to_string())),
            ("Web GUI", html!("{}", settings.web_address())),
            (
                "Fingerprint of the CA",
                html!("<code>{}</code>", ca.to_string()),
            ),
            ("CA valid until", html!("{}", with_date(*ca_until))),
        ]);
        let storage = list(vec![
            (
                "Folder",
                html!("<code>{}</code>", settings.state_dir.display().to_string()),
            ),
            ("Free on its disk", html!("{}", free(&settings.state_dir))),
            (
                "Database",
                html!("{}", bytes(size_of_database(&settings.database()))),
            ),
            (
                "Modules and versions",
                html!(
                    "{} of {}",
                    bytes(app.db.space_of_modules()?),
                    bytes(settings.modules.size)
                ),
            ),
            (
                "Runs without changes",
                html!("kept for {}", short(settings.keep_unchanged)),
            ),
            (
                "Other runs",
                html!("kept for {}", short(settings.keep_changes)),
            ),
        ]);
        let access = list(vec![
            (
                "Hosts",
                html!("{}, {} online", joined.to_string(), online.to_string()),
            ),
            (
                "Commands on hosts",
                html!("{}", yes(settings.orchestration)),
            ),
            ("Accounts", html!("{}", app.db.admins()?.len().to_string())),
            ("Sign-in provider", html!("{}", provider)),
            (
                "A session lasts",
                html!(
                    "{}, or {} without use",
                    oneself,
                    short(settings.web.limits().idle)
                ),
            ),
        ]);
        let body = html!(
            "<div class=\"columns\"><section><h2>Program</h2>{}</section><section><h2>Network</h2>{}</section>\
             <section><h2>Storage</h2>{}</section><section><h2>Hosts and access</h2>{}</section></div><h2>Access tokens</h2>{}",
            program,
            network,
            storage,
            access,
            all_tokens(&app.db.tokens()?, None)
        );
        Ok(inside(&user, Section::Server, "Server info", body))
    });
    Ok(page(html.await?))
}

/// Such as `Debian GNU/Linux 13 (trixie)`. In a container, that of its image.
fn system() -> String {
    let text = fs::read_to_string("/etc/os-release").unwrap_or_default();
    let name = text.lines().find_map(|l| l.strip_prefix("PRETTY_NAME="));
    name.map_or("Linux".into(), |name| name.trim_matches('"').into())
}

fn free(folder: &Path) -> String {
    let disk = statvfs(folder);
    disk.map_or("unknown".into(), |disk| {
        // Numbers of other sizes on a Mac.
        let free = u128::from(disk.blocks_available()) * u128::from(disk.fragment_size());
        bytes(u64::try_from(free).unwrap_or(u64::MAX))
    })
}

/// With what is not in the main file yet.
fn size_of_database(file: &Path) -> u64 {
    let log = file.with_extension("db-wal");
    let size = |file: &Path| fs::metadata(file).map_or(0, |found| found.len());
    size(file) + size(&log)
}
