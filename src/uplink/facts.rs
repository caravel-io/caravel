//! Asks a server for the facts of its hosts, as a person or a program with an access token.

use std::io::Read as _;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::{fs, io};

use anyhow::{Context as _, Result, bail};
use serde_json::Value;

use super::client::{Client, Trust, der};
use crate::config::Server;
use crate::output;
use crate::protocol::{
    AccessToken, FactsOfHosts, Fingerprint, Start, Started, WantedFacts, fits, host_name, nonce,
};

/// The largest answer to one request. The server stops at 2 MB, plus one host.
const MOST: u64 = 8 * 1024 * 1024;

fn read_token(file: Option<PathBuf>) -> Result<AccessToken> {
    let mut text = String::new();
    let file = match file {
        Some(file) if file.as_os_str() == "-" => {
            io::stdin().take(1000).read_to_string(&mut text)?;
            return AccessToken::parse(&text);
        }
        Some(file) => file,
        None => {
            let home = std::env::home_dir().context("name the access token with --token-file")?;
            home.join(".config/caravel/token")
        }
    };
    let context = || format!("reading the access token from {}", file.display());
    let opened = fs::File::open(&file).with_context(context)?;
    if opened.metadata()?.mode() & 0o004 != 0 {
        complain!(
            "{} every user can read the access token in {}; run `chmod 600` on it",
            output::warning(),
            file.display()
        );
    }
    opened
        .take(1000)
        .read_to_string(&mut text)
        .with_context(context)?;
    AccessToken::parse(&text).with_context(context)
}

/// The facts of these hosts, or of all, by name.
pub fn ask(
    server: &Server,
    names: &[String],
    token_file: Option<PathBuf>,
) -> Result<Vec<(String, Value)>> {
    server.check()?;
    let token = read_token(token_file)?;
    let shown = server.address();
    // Nothing that is sent here is secret. The token goes to nobody but the server that it is for.
    let start = Start { nonce: nonce()? };
    let started: Started = Client::new(server, Trust::Nobody)?
        .ask("join/start", &start)
        .with_context(|| format!("asking {shown}"))?;
    let ca = Fingerprint::of(&der(&started.ca)?);
    if ca != token.ca {
        bail!(
            "this is not the server that the access token is for: the fingerprint of its CA is {ca}, \
             and not {}",
            token.ca
        );
    }

    let names: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).collect();
    let mut unused: Vec<&String> = names.iter().collect();
    let (mut hosts, mut silent) = (vec![], vec![]);
    let mut after: Option<String> = None;
    loop {
        let wanted = WantedFacts {
            hosts: names.clone(),
            after: after.clone(),
        };
        // A new connection each time, as the server ends those without a certificate after a while.
        let answer: FactsOfHosts<Value> = Client::new(server, Trust::Ca(&started.ca))?
            .ask_with(&token, "facts", &wanted, MOST)
            .with_context(|| format!("asking {shown} for facts"))?;
        let last = answer.hosts.last().map(|host| host.name.clone());
        for host in answer.hosts {
            let name = host_name(&host.name)?;
            unused.retain(|unused| !fits(unused, &name));
            match host.facts {
                Some(facts) => hosts.push((name, facts)),
                None => silent.push(name),
            }
        }
        if !answer.more {
            break;
        }
        // Whatever a broken server says, this comes to an end.
        if last.is_none() || last <= after {
            bail!("{shown} gave an answer that makes no sense");
        }
        after = last;
    }
    if let Some(unused) = unused.first() {
        bail!("{shown} has no host {unused:?}");
    }
    for name in &silent {
        say!("{name} is left out, as {shown} has no facts of it yet");
    }
    if hosts.is_empty() {
        bail!("{shown} has no facts of any host yet");
    }
    Ok(hosts)
}
