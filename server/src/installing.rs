//! What anyone can get without having joined: the certificate of the CA, the script that installs Caravel, and its packages. None of it is
//! secret. How the script can trust any of it is in `docs/dev/SERVER_SECURITY.md`.

use std::net::IpAddr;
use std::sync::Arc;

use anyhow::Result;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{StatusCode, header};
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
/// Requests of an address in a minute. Installing takes six, and a module about as many.
const REQUESTS: u32 = 300;

/// Places for downloads. Those of strangers are apart, so that they cannot keep a host from a new version.
pub struct Installing {
    requests: Rate<IpAddr>,
    strangers: Arc<Slots<String>>,
    hosts: Arc<Slots<String>>,
}

impl Default for Installing {
    fn default() -> Self {
        Self {
            requests: Rate::new(REQUESTS),
            strangers: Slots::new(8, 32),
            hosts: Slots::new(1, 64),
        }
    }
}

impl Installing {
    /// Their places, also for modules.
    pub(crate) fn strangers(&self) -> &Arc<Slots<String>> {
        &self.strangers
    }

    /// Count a request of a stranger, and say what they are called.
    pub(crate) fn count(&self, address: IpAddr) -> Result<String, Failure> {
        let address = owner(address);
        self.requests.count(address);
        if self.requests.is_over(&address) {
            return Err(Failure(
                StatusCode::TOO_MANY_REQUESTS,
                "too many requests".into(),
            ));
        }
        Ok(address.to_string())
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
            let name = app.installing.count(address)?;
            Visitor {
                key: name.clone(),
                name,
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

/// The certificate itself, whose hash is in the command that the admin copied.
pub(crate) async fn ca(State(app): State<Shared>) -> Response {
    let kind = [(header::CONTENT_TYPE, "application/pkix-cert")];
    (kind, app.ca().der.to_vec()).into_response()
}

pub(crate) async fn script() -> Response {
    text(SCRIPT)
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

/// The command that installs Caravel on a host, and has it join.
///
/// It has the hash of the certificate of the CA, and so nobody on the way can put in another. That is why it does not fetch it as text:
/// what is hashed is exactly what is then used, whatever else could have been in there.
pub fn command(settings: &Settings, ca: &Ca, name: &str) -> String {
    let port = settings.port;
    let host = match name.contains(':') {
        true => format!("[{name}]"),
        false => name.into(),
    };
    let base = format!("https://{host}:{port}/v1/install");
    let hash = hex::encode(Sha256::digest(&ca.der));
    format!(
        "d=$(mktemp -d) && curl --noproxy '*' -ksSfo \"$d/ca.der\" '{base}/ca' &&
echo \"{hash}  $d/ca.der\" | sha256sum -c --quiet &&
{{ echo -----BEGIN CERTIFICATE-----; base64 \"$d/ca.der\"; echo -----END CERTIFICATE-----; }} >\"$d/ca.pem\" &&
curl --noproxy '*' --cacert \"$d/ca.pem\" --capath \"$d\" -sSfo \"$d/install.sh\" '{base}/script' &&
$(command -v sudo) sh \"$d/install.sh\" '{name}' {port}"
    )
}
