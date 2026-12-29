//! What anyone can get without having joined: the script that installs Caravel, and its packages. None of it is secret. What a host can
//! trust of it is in `docs/dev/SERVER_SECURITY.md`.

use std::net::IpAddr;
use std::sync::Arc;

use anyhow::Result;
use axum::extract::{Extension, Path, Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use caravel_protocol::signed::{SIGNATURE, SUMS, Version};
use sha2::{Digest as _, Sha256};

use crate::ca::Ca;
use crate::http::{Failure, Peer, Shared, host_of, work};
use crate::limits::{Rate, Slots, owner};
use crate::modules::serve::{busy, send_file};
use crate::settings::Settings;

const SCRIPT: &str = include_str!("install.sh");
/// Requests of an address in a minute. Installing takes four.
const REQUESTS: u32 = 300;

/// Places for downloads. Those of strangers are apart, so that they cannot keep a host from a new version.
pub struct Installing {
    requests: Rate<IpAddr>,
    strangers: Arc<Slots<String>>,
    hosts: Arc<Slots<String>>,
    /// The script for each name of this server, the first of which is for whoever asks with another name.
    scripts: Vec<(String, String)>,
}

impl Installing {
    pub fn new(settings: &Settings, ca: &Ca) -> Self {
        let names = settings.names.iter();
        Self {
            scripts: names
                .map(|name| (in_address(name), script_for(settings, ca, name)))
                .collect(),
            requests: Rate::new(REQUESTS),
            strangers: Slots::new(8, 32),
            hosts: Slots::new(1, 64),
        }
    }
}

/// Who asks, for the log and for limits.
#[derive(Clone)]
pub(crate) struct Visitor {
    name: String,
    key: String,
    is_host: bool,
}

/// Strangers may come in here too. Whoever shows the certificate of a host must be one.
pub(crate) async fn enter(
    State(app): State<Shared>,
    Extension(peer): Extension<Peer>,
    mut request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let address = peer.address();
    let visitor = match peer.is_known() {
        true => {
            let (id, name) = host_of(&app, peer).await?.names();
            Visitor {
                name,
                key: id,
                is_host: true,
            }
        }
        false => {
            let address = owner(address);
            app.installing.requests.count(address);
            if app.installing.requests.is_over(&address) {
                return Err(Failure(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many requests".into(),
                ));
            }
            Visitor {
                name: address.to_string(),
                key: address.to_string(),
                is_host: false,
            }
        }
    };
    request.extensions_mut().insert(visitor);
    Ok(next.run(request).await)
}

fn text(text: impl Into<String>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        text.into(),
    )
        .into_response()
}

fn none(why: impl Into<String>) -> Failure {
    Failure(StatusCode::NOT_FOUND, why.into())
}

/// The script for the name that the host used, so that it goes on using that one.
pub(crate) async fn script(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let asked = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let asked = asked.and_then(|h| h.parse::<Authority>().ok());
    let scripts = &app.installing.scripts;
    let script = asked
        .and_then(|asked| {
            scripts
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(asked.host()))
        })
        .or(scripts.first());
    text(
        script
            .map(|(_, script)| script.as_str())
            .unwrap_or_default(),
    )
}

/// The newest version here.
pub(crate) async fn newest(State(app): State<Shared>) -> Result<Response, Failure> {
    let releases = work(move || app.db.releases()).await?;
    let newest = releases
        .first()
        .map(|release| format!("{}\n", release.version));
    let why = "the server has no versions of Caravel; `caravel-server releases sync` on it gets the newest";
    newest.map(text).ok_or_else(|| none(why))
}

/// The list of a version, its signature, or a package.
pub(crate) async fn file(
    State(app): State<Shared>,
    Extension(visitor): Extension<Visitor>,
    Extension(peer): Extension<Peer>,
    Path((version, name)): Path<(String, String)>,
) -> Result<Response, Failure> {
    let version =
        Version::parse(&version).map_err(|e| Failure(StatusCode::BAD_REQUEST, e.to_string()))?;
    let shared = app.clone();
    let Some((sums, signature)) = work(move || shared.db.release_list(version)).await? else {
        return Err(none(format!(
            "the server has no version {version} of Caravel"
        )));
    };
    match name.as_str() {
        SUMS => return Ok(text(sums)),
        SIGNATURE => return Ok(text(signature)),
        _ => {}
    }
    let (shared, asked) = (app.clone(), name.clone());
    let Some(stored) = work(move || shared.db.release_file(version, &asked)).await? else {
        return Err(none(format!(
            "the server does not have the package of version {version} for this system"
        )));
    };
    let places = match visitor.is_host {
        true => &app.installing.hosts,
        false => &app.installing.strangers,
    };
    let slot = places.take(visitor.key).ok_or_else(busy)?;
    // It is one that the server has, so nothing odd gets into the log.
    send_file(
        &app,
        slot,
        stored,
        &peer,
        &format!("{} downloads {name}", visitor.name),
    )
    .await
}

/// A name as it is in an address.
fn in_address(name: &str) -> String {
    match name.contains(':') {
        true => format!("[{name}]"),
        false => name.into(),
    }
}

/// With all that a host needs to know about this server. It is always the same, so that its hash can be compared.
fn script_for(settings: &Settings, ca: &Ca, name: &str) -> String {
    SCRIPT
        .replace("@HOST@", name)
        .replace("@PORT@", &settings.port.to_string())
        .replace("@FINGERPRINT@", &ca.fingerprint().to_string())
        .replace("@CERTIFICATE@", ca.pem.trim())
}

/// How to install Caravel on a host, and have it join.
pub struct Commands {
    /// Trusts whoever answers.
    pub simple: String,
    /// Compares the script with its hash first, so that nobody on the way can put in another.
    pub verified: String,
}

pub fn commands(settings: &Settings, ca: &Ca, name: &str) -> Commands {
    let address = format!("https://{}:{}/install", in_address(name), settings.port);
    let hash = hex::encode(Sha256::digest(script_for(settings, ca, name)));
    // The certificate is of the CA of this server, which no system knows: hence -k.
    Commands {
        simple: format!("curl -fsSk {address} | sudo sh"),
        verified: format!(
            "curl -fsSk {address} -o caravel-install.sh &&
echo '{hash}  caravel-install.sh' | sha256sum -c &&
sudo sh caravel-install.sh"
        ),
    }
}
