//! Asks a server for the facts of its hosts, as a person or a program with an access token.

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{FactsOfHosts, WantedFacts, fits, host_name};
use serde_json::Value;

use super::access::{self, ca_for};
use super::client::{Client, Trust};
use crate::config::Server;

/// The largest answer to one request. The server stops at 2 MB, plus one host.
const MOST: u64 = 8 * 1024 * 1024;

/// What a server knows of its hosts.
pub struct Sent {
    pub hosts: Vec<(String, Value)>,
    /// Those that have not sent any facts yet.
    pub silent: Vec<String>,
}

/// The facts of these hosts, or of all, by name.
pub fn ask(server: &Server, names: &[String]) -> Result<Sent> {
    server.check()?;
    let token = access::token()?;
    let shown = server.address();
    let ca = ca_for(token, server)?;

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
        let answer: FactsOfHosts<Value> = Client::new(server, Trust::Ca(&ca))?
            .ask_packed(token, "facts", &wanted, MOST)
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
    if hosts.is_empty() {
        bail!("{shown} has no facts of any host yet");
    }
    Ok(Sent { hosts, silent })
}
