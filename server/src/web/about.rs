//! The page of the person who is signed in, and the one about the server.

use std::fs;
use std::path::Path;

use anyhow::Result;
use axum::extract::{Extension, State};
use axum::response::{IntoResponse as _, Redirect};
use caravel_protocol::time::{short, with_date};
use nix::sys::statvfs::statvfs;
use time::OffsetDateTime;

use super::html::{Html, html};
use super::pages::{Section, inside};
use super::{Answer, Shared, User, page};
use crate::ca::Ca;
use crate::db::{OpenSession, State as HostState, Token};
use crate::http::work;
use crate::rights::Action;
use crate::settings::Settings;
use crate::text::{ago, bytes};

/// What does not change while the server runs.
pub struct About {
    settings: Settings,
    fingerprint: String,
    ca_until: OffsetDateTime,
    started: OffsetDateTime,
}

impl About {
    pub fn new(settings: &Settings, ca: &Ca) -> Result<Self> {
        Ok(Self {
            settings: settings.clone(),
            fingerprint: ca.fingerprint().to_string(),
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
    let html = work(move || {
        let account = app.db.admins()?.into_iter().find(|a| a.name == user.name);
        let sessions = app.db.sessions_of(&user.name, app.limits)?;
        let tokens = match user.may(Action::SeeServer) {
            true => Some(app.db.tokens()?),
            false => None,
        };
        let provider = app.provider.as_ref().map_or("the provider", |p| p.name());
        let how = match account.is_some_and(|a| a.oidc) {
            true => html!("through {}", provider),
            false => html!("with a password"),
        };
        Ok(account_page(&user, how, &sessions, tokens.as_deref()))
    });
    Ok(page(html.await?))
}

fn account_page(
    user: &User,
    how: Html,
    sessions: &[OpenSession],
    tokens: Option<&[Token]>,
) -> Html {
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
        "{}{}<h2>Sessions</h2><div class=\"wide\"><table><thead><tr><th>Signed in</th><th>Last used</th><th></th></tr></thead>\
         <tbody>{}</tbody></table></div>{}{}",
        list(vec![("Role", html!("{}", role)), ("Signs in", how)]),
        form("/sign-out", "Sign out"),
        rows,
        others,
        tokens.map(all_tokens).unwrap_or_default()
    );
    inside(user, Section::Account, &user.name, body)
}

fn all_tokens(tokens: &[Token]) -> Html {
    let now = OffsetDateTime::now_utc();
    let rows: Html = (tokens.iter())
        .map(|token| {
            let until = match token.until > now {
                true => html!("{}", with_date(token.until)),
                false => html!("<span class=\"warn\">expired</span>"),
            };
            html!(
                "<tr><th>{}</th><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                token.name,
                token.rights.to_string(),
                with_date(token.made_at),
                until,
                token.used_at.map_or("never".into(), ago)
            )
        })
        .collect();
    let table = match tokens.is_empty() {
        true => html!("<p class=\"soft\">There are none.</p>"),
        false => html!(
            "<div class=\"wide\"><table><thead><tr><th>Name</th><th>May</th><th>Made</th><th>Until</th><th>Last used</th></tr></thead>\
             <tbody>{}</tbody></table></div>",
            rows
        ),
    };
    html!(
        "<h2>Access tokens</h2><p class=\"soft\">These are all tokens of the server, as a token does not belong to an account. \
         <code>caravel-server tokens</code> on the server makes and removes them.</p>{}",
        table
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
            fingerprint,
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
                html!("<code>{}</code>", fingerprint),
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
            "<h2>Program</h2>{}<h2>Network</h2>{}<h2>Storage</h2>{}<h2>Hosts and access</h2>{}",
            program,
            network,
            storage,
            access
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
        bytes(disk.blocks_available().saturating_mul(disk.fragment_size()))
    })
}

/// With what is not in the main file yet.
fn size_of_database(file: &Path) -> u64 {
    let log = file.with_extension("db-wal");
    let size = |file: &Path| fs::metadata(file).map_or(0, |found| found.len());
    size(file) + size(&log)
}
