//! What a host and `caravel-server` say to each other. Both programs use this file.
//!
//! Why joining works as it does is in `docs/dev/SERVER_SECURITY.md`. Change nothing here without
//! reading that first.

use std::time::Duration;

use anyhow::{Result, bail};
use aws_lc_rs::{digest, hmac, rand};
use rcgen::KeyPair;
use serde::{Deserialize, Serialize};

/// The port of the server, unless it is set to another.
pub const PORT: u16 = 9140;

/// Everything to do with joining is small.
pub const MOST_FOR_JOINING: usize = 16 * 1024;
/// The largest report that is sent, compressed.
pub const MOST_FOR_REPORT: usize = 2 * 1024 * 1024;
/// The same, before compressing it.
pub const MOST_UNPACKED: usize = 16 * 1024 * 1024;

/// The most text of the facts in it. The server keeps a run without them if there is more.
pub const MOST_FACTS: usize = 1024 * 1024;

/// The largest message on the open connection, in either direction.
pub const MOST_FOR_MESSAGE: usize = 64 * 1024;
/// How often the server asks whether a host is still there. Firewalls drop connections that are idle for longer,
/// often after a minute.
pub const PING: Duration = Duration::from_secs(30);
/// After this long without a word, the other side is gone.
pub const SILENCE: Duration = Duration::from_secs(75);

/// How often a host that has nothing to send says that it is there. While it is connected, the server notes that by itself, as often.
pub const HELLO: Duration = Duration::from_secs(5 * 60);
/// How long the server keeps a connection on which nothing happens. A host ends it before that.
pub const IDLE: Duration = Duration::from_secs(20);
/// How long the server gives one file of a module, in either direction. A host waits a little longer, so that the answer of the server
/// is the one that counts.
pub const TRANSFER: Duration = Duration::from_secs(15 * 60);

/// What the HTTP status of a refusal means to a host.
pub mod refused {
    /// The server does not know this host, or not with this certificate. **On what the agent asks for by itself, no other
    /// refusal may have this status**, as the host then stops its commands and sends no more reports.
    pub const REMOVED: u16 = 403;
    /// What it sent is not valid, or too large.
    pub const WRONG: u16 = 400;
    pub const TOO_LARGE: u16 = 413;
    /// The server has no place now.
    pub const TOO_MANY: u16 = 429;
    pub const BUSY: u16 = 503;

    /// Whether the same request will never do.
    pub fn is_for_good(status: u16) -> bool {
        [WRONG, TOO_LARGE].contains(&status)
    }

    /// Whether to ask again a little later.
    pub fn is_for_now(status: u16) -> bool {
        [TOO_MANY, BUSY].contains(&status)
    }
}

/// Why the server ended the open connection.
pub mod closed {
    /// It does not know this host, or not with this certificate.
    pub const REMOVED: u16 = 4001;
    /// Another connection of the same host began.
    pub const REPLACED: u16 = 4002;
    pub const TOO_MUCH: u16 = 4003;
    /// For no reason that matters to the host.
    pub const AGAIN: u16 = 4004;
}

/// The most packages in the list of a host. A server refuses more.
pub const MOST_PACKAGES: usize = 20_000;

/// A package that a host has installed. The list is in `packages` of the report that it sends: `null` if
/// `package_info = false`, and not there if the packages could not be listed.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackageInfo {
    pub name: String,
    /// With the epoch, if it has one.
    pub version: String,
    pub arch: String,
}

/// The first request for joining, over a connection that proves nothing yet.
#[derive(Serialize, Deserialize)]
pub struct Start {
    /// Random, and new each time.
    pub nonce: String,
}

#[derive(Serialize, Deserialize)]
pub struct Started {
    /// The certificate of the server's CA, as PEM.
    pub ca: String,
    /// The server's nonce. It is good for one try, within a minute.
    pub nonce: String,
    /// That the server has the pre-shared key: see [`Psk::prove_server`].
    pub proof: String,
}

/// The request to join. A host that waits sends it again and again, without the proof.
#[derive(Serialize, Deserialize)]
pub struct Join {
    /// What the host wants to be called.
    pub name: String,
    /// A signing request, as PEM. Only its key counts.
    pub request: String,
    pub proof: Option<Proof>,
}

#[derive(Serialize, Deserialize)]
pub struct Proof {
    pub host_nonce: String,
    pub server_nonce: String,
    /// See [`Psk::prove_host`].
    pub proof: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Joined {
    /// The host is in, and this is its certificate.
    Joined {
        name: String,
        certificate: String,
    },
    /// An admin has to approve it.
    Waiting {
        /// Another host has this name. Only said to those with the pre-shared key.
        #[serde(default)]
        taken: bool,
    },
    Refused,
}

/// A new certificate for a host that has joined.
#[derive(Serialize, Deserialize)]
pub struct Renew {
    /// A signing request with the new key, as PEM.
    pub request: String,
}

#[derive(Serialize, Deserialize)]
pub struct Renewed {
    pub certificate: String,
}

/// Asks for the facts of hosts. For people and CI with an [`AccessToken`], and never for hosts.
#[derive(Serialize, Deserialize)]
pub struct WantedFacts {
    /// Names, or patterns such as `web*`. Empty for all hosts.
    pub hosts: Vec<String>,
    /// Only those that come after this name, as the answer may be in parts.
    pub after: Option<String>,
}

/// The facts of some hosts, ordered by name. `T` is JSON.
#[derive(Serialize, Deserialize)]
pub struct FactsOfHosts<T> {
    pub hosts: Vec<FactsOfHost<T>>,
    /// Whether there may be more, after the last of these.
    pub more: bool,
}

#[derive(Serialize, Deserialize)]
pub struct FactsOfHost<T> {
    pub name: String,
    /// From its last report, if there was one.
    pub facts: Option<T>,
}

/// What comes with every status that is not a success.
#[derive(Serialize, Deserialize)]
pub struct Problem {
    pub error: String,
}

/// The pre-shared key: a random secret, and the fingerprint of the CA it is for.
///
/// The fingerprint tells a host that it talks to the right server, even to someone who also has the
/// key. Its text is `cvl1-<fingerprint>-<secret>`.
pub struct Psk {
    pub ca: Fingerprint,
    secret: [u8; 32],
}

/// Lets a person or a program ask the server for something, without being a host.
///
/// Like a pre-shared key, it has the fingerprint of the CA in it, so whoever uses it knows the right
/// server without being asked. Its text is `cvlt1-<fingerprint>-<secret>`. Unlike that key, it is sent to
/// the server, but only once the server has proved that it has the CA.
pub struct AccessToken {
    pub ca: Fingerprint,
    /// 32 random bytes, as text.
    pub secret: String,
}

impl AccessToken {
    pub fn generate(ca: Fingerprint) -> Result<Self> {
        let secret = nonce()?;
        Ok(Self { ca, secret })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.trim().split('-').collect();
        if let ["cvlt1", ca, secret] = parts[..]
            && let Ok(ca) = Fingerprint::parse(ca)
            && hex::decode(secret).is_ok_and(|secret| secret.len() == 32)
        {
            let secret = secret.to_lowercase();
            return Ok(Self { ca, secret });
        }
        // Without the text, as that is a secret.
        bail!("this is not an access token; `caravel-server tokens add` makes one")
    }

    pub fn text(&self) -> String {
        format!("cvlt1-{}-{}", hex::encode(self.ca.0), self.secret)
    }
}

/// What both proofs are about.
pub struct Exchange<'a> {
    /// The certificate of the CA, as DER.
    pub ca: &'a [u8],
    pub host_nonce: &'a str,
    pub server_nonce: &'a str,
}

impl Psk {
    pub fn generate(ca: Fingerprint) -> Result<Self> {
        let mut secret = [0; 32];
        fill(&mut secret)?;
        Ok(Self { ca, secret })
    }

    /// Read a key. The secret has one length, so there are no weak ones.
    pub fn parse(text: &str) -> Result<Self> {
        let mut parts = text.trim().split('-');
        let parts = (parts.next(), parts.next(), parts.next(), parts.next());
        if let (Some("cvl1"), Some(ca), Some(secret), None) = parts
            && let Ok(ca) = Fingerprint::parse(ca)
            && let Ok(secret) = <[u8; 32]>::try_from(hex::decode(secret).unwrap_or_default())
        {
            return Ok(Self { ca, secret });
        }
        // Without the text, as that is a secret.
        bail!("this is not a pre-shared key; `caravel-server psk show` prints it")
    }

    pub fn text(&self) -> String {
        format!(
            "cvl1-{}-{}",
            hex::encode(self.ca.0),
            hex::encode(self.secret)
        )
    }

    /// Proves that the server has the key, for this CA and the host's nonce.
    pub fn prove_server(&self, exchange: &Exchange) -> String {
        self.sign(&server_fields(exchange))
    }

    pub fn is_server(&self, exchange: &Exchange, proof: &str) -> bool {
        self.verify(&server_fields(exchange), proof)
    }

    /// Proves that the host has the key. It says which CA it saw, both nonces, and which public key
    /// and name it wants a certificate for, so it is of no use for anything else.
    pub fn prove_host(&self, exchange: &Exchange, public_key: &[u8], name: &str) -> String {
        self.sign(&host_fields(exchange, public_key, name))
    }

    pub fn is_host(&self, exchange: &Exchange, public_key: &[u8], name: &str, proof: &str) -> bool {
        self.verify(&host_fields(exchange, public_key, name), proof)
    }

    fn sign(&self, message: &[u8]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.secret);
        hex::encode(hmac::sign(&key, message))
    }

    /// In constant time.
    fn verify(&self, message: &[u8], proof: &str) -> bool {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.secret);
        hex::decode(proof).is_ok_and(|proof| hmac::verify(&key, message, &proof).is_ok())
    }
}

fn server_fields(e: &Exchange) -> Vec<u8> {
    let (ca, host, server) = (sha256(e.ca), e.host_nonce, e.server_nonce);
    fields(&[
        b"caravel join 1: server",
        &ca,
        host.as_bytes(),
        server.as_bytes(),
    ])
}

fn host_fields(e: &Exchange, public_key: &[u8], name: &str) -> Vec<u8> {
    let (ca, host, server) = (sha256(e.ca), e.host_nonce, e.server_nonce);
    let public_key = sha256(public_key);
    let what: &[u8] = b"caravel join 1: host";
    fields(&[
        what,
        &ca,
        host.as_bytes(),
        server.as_bytes(),
        &public_key,
        name.as_bytes(),
    ])
}

/// Each with its length in front, so that no two lists look the same.
fn fields(fields: &[&[u8]]) -> Vec<u8> {
    let with_length = |field: &&[u8]| [&(field.len() as u64).to_be_bytes(), *field].concat();
    fields.iter().flat_map(with_length).collect()
}

pub fn sha256(bytes: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, bytes).as_ref().to_vec()
}

fn fill(bytes: &mut [u8]) -> Result<()> {
    match rand::fill(bytes) {
        Ok(()) => Ok(()),
        Err(_) => bail!("the system has no random numbers"),
    }
}

/// 32 random bytes, as text.
pub fn nonce() -> Result<String> {
    let mut bytes = [0; 32];
    fill(&mut bytes)?;
    Ok(hex::encode(bytes))
}

/// A new private key, for a host, the server or the CA. All are ECDSA P-256.
pub fn new_key() -> Result<KeyPair> {
    Ok(KeyPair::generate_for(KEYS)?)
}

/// The only kind of key in use, so that there is nothing to negotiate.
pub static KEYS: &rcgen::SignatureAlgorithm = &rcgen::PKCS_ECDSA_P256_SHA256;

/// Something short enough for people to compare: half of a SHA-256. Finding another key or
/// certificate with the same one takes 2^128 tries.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fingerprint([u8; 16]);

impl Fingerprint {
    /// Of a certificate, or of a public key, as DER.
    pub fn of(der: &[u8]) -> Self {
        let mut half = [0; 16];
        half.iter_mut()
            .zip(sha256(der))
            .for_each(|(to, from)| *to = from);
        Self(half)
    }

    /// Read one, with or without the dashes.
    pub fn parse(text: &str) -> Result<Self> {
        let digits: String = text.trim().chars().filter(|c| *c != '-').collect();
        match hex::decode(digits).map(<[u8; 16]>::try_from) {
            Ok(Ok(bytes)) => Ok(Self(bytes)),
            _ => bail!("a fingerprint is 32 hexadecimal digits, such as 3f1c-2ab9-..."),
        }
    }
}

/// Such as `3f1c-2ab9-...`, in eight groups.
impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let groups: Vec<String> = self.0.chunks(2).map(hex::encode).collect();
        f.write_str(&groups.join("-"))
    }
}

/// Check and tidy the name of a host. Names are used in logs, tables and commands.
pub fn host_name(name: &str) -> Result<String> {
    let name = name.trim_end_matches('.').to_lowercase();
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    let fine = (1..=253).contains(&name.len())
        && name.chars().all(allowed)
        && name.starts_with(|c: char| c.is_ascii_alphanumeric());
    if !fine {
        bail!("the name of a host is made of letters, digits, `-`, `_` and `.`");
    }
    // What a system without a name says. Many hosts would have it.
    if name == "localhost" || name.starts_with("localhost.") {
        bail!("this host has no name of its own yet");
    }
    Ok(name)
}

/// Whether a name fits a pattern, in which `*` stands for anything.
pub fn fits(pattern: &str, name: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(mut left) = name.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let last = parts.pop().unwrap_or_default();
    for part in parts {
        match left.split_once(part) {
            Some((_, after)) => left = after,
            None => return false,
        }
    }
    left.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const E: Exchange = Exchange {
        ca: b"ca",
        host_nonce: "a",
        server_nonce: "b",
    };

    #[test]
    fn keys_are_read_and_weak_ones_refused() {
        let key = Psk::generate(Fingerprint::of(b"ca")).unwrap();
        let text = key.text();
        let read = Psk::parse(&format!(" {text}\n")).unwrap();
        assert!(read.secret == key.secret && read.ca == key.ca);
        assert_ne!(Psk::generate(key.ca).unwrap().text(), text);
        for wrong in [
            "",
            "secret",
            "cvl1-00-00",
            &text[..text.len() - 2],
            &format!("{text}-0"),
        ] {
            let error = Psk::parse(wrong).map(drop).unwrap_err().to_string();
            assert!(!error.contains("00"), "{error}");
        }
    }

    #[test]
    fn a_token_is_not_a_pre_shared_key() {
        let token = AccessToken::generate(Fingerprint::of(b"ca")).unwrap();
        let text = token.text();
        let read = AccessToken::parse(&format!("{text}\n")).unwrap();
        assert!(read.secret == token.secret && read.ca == token.ca);
        assert!(Psk::parse(&text).is_err());
        let psk = Psk::generate(token.ca).unwrap().text();
        for wrong in ["", &psk, &text[..text.len() - 2], &format!("{text}-0")] {
            assert!(AccessToken::parse(wrong).is_err());
        }
    }

    #[test]
    fn a_proof_is_good_for_one_thing_only() {
        let key = Psk::generate(Fingerprint::of(b"ca")).unwrap();
        let other = Psk::generate(key.ca).unwrap();
        let proof = key.prove_host(&E, b"key", "web1");
        assert!(key.is_host(&E, b"key", "web1", &proof));
        assert!(!other.is_host(&E, b"key", "web1", &proof));
        assert!(!key.is_host(&E, b"other", "web1", &proof));
        assert!(!key.is_host(&E, b"key", "web2", &proof));
        for e in [
            Exchange { ca: b"x", ..E },
            Exchange {
                host_nonce: "x",
                ..E
            },
            Exchange {
                server_nonce: "x",
                ..E
            },
            // The same letters, split differently.
            Exchange {
                host_nonce: "ab",
                server_nonce: "",
                ..E
            },
        ] {
            assert!(!key.is_host(&e, b"key", "web1", &proof));
            assert!(!key.is_server(&e, &key.prove_server(&E)));
        }
        assert!(key.is_server(&E, &key.prove_server(&E)));
        // Neither can stand in for the other, and rubbish is no proof.
        assert!(!key.is_server(&E, &proof));
        for rubbish in ["", "zz", "00"] {
            assert!(!key.is_server(&E, rubbish));
        }
    }

    #[test]
    fn fingerprints_and_names() {
        let print = Fingerprint::of(b"x");
        assert_eq!(print.to_string().len(), 39);
        assert_eq!(Fingerprint::parse(&print.to_string()).unwrap(), print);
        assert_eq!(
            Fingerprint::parse(&print.to_string().replace('-', "")).unwrap(),
            print
        );
        assert!(Fingerprint::parse("3f1c-2ab9").is_err());
        assert_eq!(host_name("Web1.Example.org.").unwrap(), "web1.example.org");
        let long = "a".repeat(254);
        for wrong in ["", "-x", "a b", "a\x1b[2J", "a/b", "é", "localhost", &long] {
            assert!(host_name(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn patterns() {
        for (pattern, name) in [
            ("web1", "web1"),
            ("web*", "web1.example.org"),
            ("*.example.org", "web1.example.org"),
            ("w*1*org", "web1.example.org"),
            ("*", "a"),
            ("a*a", "aa"),
            ("a**", "a"),
        ] {
            assert!(fits(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in [
            ("web1", "web10"),
            ("web*", "db1"),
            ("a*a", "a"),
            ("", "a"),
            ("*b*", "a"),
        ] {
            assert!(!fits(pattern, name), "{pattern} {name}");
        }
    }
}
