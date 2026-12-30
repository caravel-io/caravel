//! How this computer shows a server who it is, apart from when it joins or reports.
//!
//! A host that has joined has its certificate. People and CI have an access token, in a file or on standard
//! input, as other users can see arguments and variables.

use std::io::ErrorKind;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::{fs, io};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{AccessToken, Fingerprint, Start, Started, nonce};
use nix::unistd::Uid;

use super::client::{Client, Trust, der};
use super::identity::Identity;
use crate::config::Server;
use crate::output;
use crate::state;

/// The file that was named on the command line, or `-`.
static CHOSEN: OnceLock<PathBuf> = OnceLock::new();
/// The token, once it was read. Standard input can only be read once.
static TOKEN: OnceLock<AccessToken> = OnceLock::new();

/// Take the access token from this file, instead of the usual one.
pub fn use_token_file(file: Option<PathBuf>) {
    if let Some(file) = file {
        let _ = CHOSEN.set(file);
    }
}

fn usual_file() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".config/caravel/token"))
}

/// The access token of whoever runs this.
pub fn token() -> Result<&'static AccessToken> {
    if let Some(token) = TOKEN.get() {
        return Ok(token);
    }
    let token = match CHOSEN.get() {
        Some(file) if file.as_os_str() == "-" => {
            let mut text = String::new();
            io::stdin().take(1000).read_to_string(&mut text)?;
            AccessToken::parse(&text)?
        }
        Some(file) => read(file)?,
        None => read(&usual_file().context("name the access token with --token-file")?)?,
    };
    Ok(TOKEN.get_or_init(|| token))
}

/// Warn about a key in a file that every user can read.
pub(super) fn warn_if_open(opened: &fs::File, what: &str, file: &Path) -> Result<()> {
    let meta = opened.metadata()?;
    // Not for a pipe.
    if meta.is_file() && meta.mode() & 0o004 != 0 {
        complain!(
            "{} every user can read the {what} in {}; run `chmod 600` on it",
            output::warning(),
            file.display()
        );
    }
    Ok(())
}

fn read(file: &Path) -> Result<AccessToken> {
    let context = || format!("reading the access token from {}", file.display());
    let opened = fs::File::open(file).with_context(context)?;
    warn_if_open(&opened, "access token", file)?;
    let mut text = String::new();
    opened
        .take(1000)
        .read_to_string(&mut text)
        .with_context(context)?;
    AccessToken::parse(&text).with_context(context)
}

/// The CA of a server, if it is the one that the token is for. The token goes to nobody else, and nothing that is
/// sent here is secret.
pub fn ca_for(token: &AccessToken, server: &Server) -> Result<String> {
    let start = Start { nonce: nonce()? };
    let started: Started = Client::new(server, Trust::Nobody)?
        .ask("join/start", &start)
        .with_context(|| format!("asking {}", server.address()))?;
    let ca = Fingerprint::of(&der(&started.ca)?);
    if ca != token.ca {
        bail!(
            "this is not the server that the access token is for: the fingerprint of its CA is {ca}, \
             and not {}",
            token.ca
        );
    }
    Ok(started.ca)
}

/// How to show who this is.
pub enum Access {
    Host(Box<Identity>),
    Token {
        token: &'static AccessToken,
        /// Certificate of the server's CA.
        ca: String,
    },
}

/// What this host has to show, if it has joined a server and whoever runs this may use it.
fn joined() -> Result<Option<Identity>> {
    match Identity::read(&state::dir()?) {
        Ok(identity) => Ok(identity.filter(|i| i.certificate.is_some())),
        Err(e) => match e.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(ErrorKind::PermissionDenied) if !Uid::effective().is_root() => Ok(None),
            _ => Err(e),
        },
    }
}

impl Access {
    /// The token that was named, or else the certificate of this host, or else the usual token.
    pub fn to(server: &Server) -> Result<Self> {
        if CHOSEN.get().is_none() {
            if let Some(identity) = joined()? {
                return Ok(Self::Host(Box::new(identity)));
            }
            if usual_file().is_none_or(|file| !file.exists()) {
                let file = usual_file().map_or(String::new(), |f| format!(" in {}", f.display()));
                bail!(
                    "this host has not joined {}, and there is no access token{file}",
                    server.address()
                );
            }
        }
        Self::with_token(server)
    }

    /// For what no host may do.
    pub fn with_token(server: &Server) -> Result<Self> {
        let token = token()?;
        let ca = ca_for(token, server)?;
        Ok(Self::Token { token, ca })
    }

    /// A new connection, which this server gets only so much time for if it is without a certificate.
    pub fn client(&self, server: &Server) -> Result<Client> {
        match self {
            Self::Host(identity) => Client::new(server, Trust::Joined(identity)),
            Self::Token { ca, .. } => Client::new(server, Trust::Ca(ca)),
        }
    }

    pub fn token(&self) -> Option<&AccessToken> {
        match self {
            Self::Host(_) => None,
            Self::Token { token, .. } => Some(token),
        }
    }
}
