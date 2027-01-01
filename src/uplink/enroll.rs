//! Joining a server. How it works, and why, is in `docs/dev/SERVER_SECURITY.md`.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{
    Exchange, Fingerprint, Join, Joined, Proof, Psk, Start, Started, host_name, nonce, refused,
};

use super::access::warn_if_open;
use super::client::{Client, Failure, Trust, der};
use super::identity::{self, Identity};
use super::{LinkState, write_link};
use crate::config::{self, Server};
use crate::output;
use crate::state;

pub struct Options {
    pub server: Server,
    /// Instead of the host's own name.
    pub name: Option<String>,
    /// A file with the pre-shared key, or `-`.
    pub psk_file: Option<PathBuf>,
    /// Of the server's CA.
    pub fingerprint: Option<Fingerprint>,
}

/// What this host calls itself.
pub fn own_name() -> Result<String> {
    let name = nix::unistd::gethostname().context("asking for the name of this host")?;
    host_name(&name.to_string_lossy())
}

fn read_psk(file: &Path) -> Result<Psk> {
    let mut text = String::new();
    // More than a key is no key, whatever it is.
    let read = match file.to_str() {
        Some("-") => std::io::stdin().take(1000).read_to_string(&mut text),
        _ => fs::File::open(file).and_then(|f| {
            warn_if_open(&f, "pre-shared key", file).map_err(std::io::Error::other)?;
            f.take(1000).read_to_string(&mut text)
        }),
    };
    read.with_context(|| format!("reading the pre-shared key from {}", file.display()))?;
    Psk::parse(&text)
}

/// Join, or ask to. Prints what came of it.
pub fn enroll(options: Options) -> Result<()> {
    let Options {
        server,
        name,
        psk_file,
        fingerprint,
    } = options;
    let state = state::dir()?;
    let _lock = identity::lock(&state)?;
    let psk = psk_file.as_deref().map(read_psk).transpose()?;
    let name = match name {
        Some(name) => host_name(&name)?,
        None => own_name().context("name this host with --name")?,
    };

    // Nothing that is sent here is secret, and nothing that comes back is trusted yet.
    let host_nonce = nonce()?;
    let start = Start {
        nonce: host_nonce.clone(),
    };
    let shown = server.address();
    let started: Started = Client::new(&server, Trust::Nobody)?
        .ask("join/start", &start)
        .with_context(|| format!("asking {shown}"))?;
    let ca = der(&started.ca)?;
    let exchange = Exchange {
        ca: &ca,
        host_nonce: &host_nonce,
        server_nonce: &started.nonce,
    };
    let old = Identity::read(&state)?;
    let known = old.as_ref().is_some_and(|old| old.ca == started.ca);
    check_server(&exchange, &started.proof, psk.as_ref(), fingerprint, known)?;

    // From here on, the server has to have a certificate of that CA.
    if let Some(old) = old
        .as_ref()
        .filter(|old| known && old.certificate.is_some())
    {
        match Client::new(&server, Trust::Joined(old))?.hello() {
            Ok(()) => {
                set_server(&server)?;
                say!("this host has joined {shown} already, as {}", old.name);
                return note_quietly(&state, LinkState::Connected, old);
            }
            // It was removed, and may ask again.
            Err(Failure::Refused(refused::REMOVED, _)) => {}
            Err(e) => return Err(e).with_context(|| format!("asking {shown}")),
        }
    }
    // The same key again if it was interrupted: the server may know it already.
    let again = old.filter(|old| known && old.certificate.is_none() && old.name == name);
    let mut identity = match again {
        Some(old) if !old.is_of_another_machine() => old,
        _ => Identity::new(name, started.ca.clone())?,
    };
    identity.save(&state)?;
    let proof = match &psk {
        Some(psk) => Some(Proof {
            proof: psk.prove_host(&exchange, &identity.public_key()?, &identity.name),
            host_nonce: host_nonce.clone(),
            server_nonce: started.nonce.clone(),
        }),
        None => None,
    };
    let client = Client::new(&server, Trust::Ca(&started.ca))?;
    let answer = ask(&state, &client, &mut identity, proof);
    let answer = answer.with_context(|| format!("asking {shown} to join"))?;
    let name = &identity.name;
    match answer {
        Joined::Joined { .. } => {
            set_server(&server)?;
            say!("joined {shown} as {name}");
            note_quietly(&state, LinkState::Connected, &identity)
        }
        Joined::Waiting { taken } => {
            set_server(&server)?;
            if taken {
                say!("the server has another host that is called {name}");
            }
            say!("{name} joins {shown} once an admin approves it there");
            say!("fingerprint of this host: {}", identity.fingerprint()?);
            note_quietly(&state, LinkState::Waiting, &identity)
        }
        Joined::Refused => bail!("an admin refused to let {name} join {shown}"),
    }
}

fn note_quietly(state: &Path, new: LinkState, identity: &Identity) -> Result<()> {
    write_link(state, new, Some(identity), false, None).map(drop)
}

/// Whether this is the right server. An error if there is no way to tell.
fn check_server(
    exchange: &Exchange,
    proof: &str,
    psk: Option<&Psk>,
    fingerprint: Option<Fingerprint>,
    known: bool,
) -> Result<()> {
    let ca = Fingerprint::of(exchange.ca);
    let wanted = [psk.map(|psk| psk.ca), fingerprint];
    for wanted in wanted.into_iter().flatten() {
        if wanted != ca {
            bail!(
                "this is not the right server: the fingerprint of its CA is {ca}, and not {wanted}"
            );
        }
    }
    match psk {
        Some(psk) if !psk.is_server(exchange, proof) => {
            bail!("the server has another pre-shared key; it may have been changed since")
        }
        Some(_) => Ok(()),
        None if fingerprint.is_some() || known => Ok(()),
        None if output::can_ask() => {
            say!("fingerprint of the server's CA: {ca}");
            say!(
                "`sudo caravel-server fingerprint` on the server shows the same one, if this is your server"
            );
            if !output::agrees("Is it the same? [y/N] ", false)? {
                bail!("not joined");
            }
            Ok(())
        }
        None => bail!(
            "there is no way to tell whether this is the right server; use --psk-file or \
             --fingerprint"
        ),
    }
}

/// Ask to join, and keep the certificate if there is one.
pub(super) fn ask(
    state: &Path,
    client: &Client,
    identity: &mut Identity,
    proof: Option<Proof>,
) -> Result<Joined, Failure> {
    let join = Join {
        name: identity.name.clone(),
        request: identity.request()?,
        proof,
    };
    let answer = client.ask("join", &join)?;
    if let Joined::Joined { name, certificate } = &answer {
        identity.name = host_name(name)?;
        identity.certify(certificate.clone())?;
        identity.save(state)?;
    }
    Ok(answer)
}

/// Set the server in the settings of this machine, and leave all else in there alone.
fn set_server(server: &Server) -> Result<()> {
    let same = |now: &Server| (&now.host, now.port) == (&server.host, server.port);
    if config::read()?.server.as_ref().is_some_and(same) {
        return Ok(());
    }
    // The file itself, if it is a link.
    let file = config::path();
    let file = file.canonicalize().unwrap_or_else(|_| file.into());
    if !file.exists() {
        output::create_file(&file, config::STARTER.as_bytes(), 0o644)?;
    }
    let text = fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
    let mut document: toml_edit::DocumentMut = text.parse()?;
    // The rest of the section stays too: whoever set `package_info = false` means any server.
    let table = document["server"].or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    table["host"] = toml_edit::value(&server.host);
    table["port"] = match server.port {
        caravel_protocol::messages::PORT => toml_edit::Item::None,
        port => toml_edit::value(i64::from(port)),
    };
    let text = document.to_string();
    config::check(&text).with_context(|| config::refused(&file))?;
    output::replace_file(&file, text.as_bytes(), 0o644)?;
    say!("set the server in {}", file.display());
    Ok(())
}
