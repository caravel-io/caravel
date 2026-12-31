//! Lets hosts join. Anyone who reaches the port can talk to this. How it works, and why it holds, is
//! in `docs/dev/SERVER_SECURITY.md`.

use std::collections::HashMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use aws_lc_rs::hmac;
use caravel_protocol::messages::{Exchange, Join, Joined, Psk, Started, host_name, nonce};
use caravel_protocol::output;
use caravel_protocol::{complain, say};

use crate::ca::{Ca, Request};
use crate::db::{self, Answer, Db};
use crate::limits::{Rate, lock, owner};

/// How long a nonce of the server is good for.
const NONCE: u64 = 60;
/// Failed tries, and new hosts in the queue, for each address and minute.
const TRIES: u32 = 20;
/// Requests of any kind, for each address and minute. Many hosts can share one address.
const REQUESTS: u32 = 3000;

pub struct Joining {
    psk: PathBuf,
    started: Instant,
    /// Signs the nonces that this server gave out, so that it need not remember them.
    nonces: hmac::Key,
    /// Nonces that came with a good proof. Each counts once.
    used: Mutex<HashMap<String, Instant>>,
    tries: Rate<IpAddr>,
    requests: Rate<IpAddr>,
}

/// Why someone does not get in, with an HTTP status.
#[derive(Debug)]
pub struct No(pub u16, pub &'static str);

pub enum Outcome {
    Yes(Joined),
    No(No),
}

/// The pre-shared key as it is now. Without the file, no host can join with a key.
pub fn read_psk(file: &Path) -> Result<Option<Psk>> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(
            Psk::parse(&text).with_context(|| format!("reading {}", file.display()))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

/// Whether a host's nonce looks like one, so that nothing long is worked on.
fn is_nonce(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Joining {
    pub fn new(psk: PathBuf) -> Result<Self> {
        let key = nonce()?;
        Ok(Self {
            psk,
            started: Instant::now(),
            nonces: hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()),
            used: Mutex::default(),
            tries: Rate::new(TRIES),
            requests: Rate::new(REQUESTS),
        })
    }

    /// Whether this address has to wait. Asking counts as a request.
    pub fn is_blocked(&self, from: IpAddr) -> bool {
        let from = owner(from);
        self.requests.count(from);
        self.tries.is_over(&from) || self.requests.is_over(&from)
    }

    /// `<time>.<random>.<signature over both and the host's nonce>`
    fn server_nonce(&self, host_nonce: &str) -> Result<String> {
        let (time, random) = (self.started.elapsed().as_secs(), nonce()?);
        let signature = self.sign_nonce(time, &random, host_nonce);
        Ok(format!("{time}.{random}.{signature}"))
    }

    fn sign_nonce(&self, time: u64, random: &str, host_nonce: &str) -> String {
        let message = format!("{time}.{random}.{host_nonce}");
        let signature = hmac::sign(&self.nonces, message.as_bytes());
        signature
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn is_ours(&self, server_nonce: &str, host_nonce: &str) -> bool {
        let parts: Vec<&str> = server_nonce.split('.').collect();
        let [time, random, signature] = parts[..] else {
            return false;
        };
        let Ok(time) = time.parse::<u64>() else {
            return false;
        };
        let age = self.started.elapsed().as_secs().checked_sub(time);
        let ours = self.sign_nonce(time, random, host_nonce);
        let same = aws_lc_rs::constant_time::verify_slices_are_equal(
            ours.as_bytes(),
            signature.as_bytes(),
        );
        same.is_ok() && age.is_some_and(|age| age < NONCE)
    }

    /// Use up a nonce. Returns whether it was still unused.
    fn use_up(&self, server_nonce: &str) -> bool {
        let mut used = lock(&self.used);
        used.retain(|_, at| at.elapsed() < Duration::from_secs(NONCE + 1));
        used.insert(server_nonce.into(), Instant::now()).is_none()
    }

    /// Say which CA this server has, and prove that it has the pre-shared key.
    pub fn start(&self, ca: &Ca, host_nonce: &str) -> Result<Option<Started>> {
        if !is_nonce(host_nonce) {
            return Ok(None);
        }
        let server_nonce = self.server_nonce(host_nonce)?;
        let exchange = Exchange {
            ca: &ca.der,
            host_nonce,
            server_nonce: &server_nonce,
        };
        let proof = read_psk(&self.psk)?.map(|psk| psk.prove_server(&exchange));
        Ok(Some(Started {
            proof: proof.unwrap_or_default(),
            ca: ca.pem.clone(),
            nonce: server_nonce,
        }))
    }

    pub fn join(&self, ca: &Ca, db: &Db, from: IpAddr, join: &Join) -> Result<Outcome> {
        let failed = |status, why| {
            self.tries.count(owner(from));
            Ok(Outcome::No(No(status, why)))
        };
        let Ok(name) = host_name(&join.name) else {
            return failed(400, "this is not a name for a host");
        };
        let request = match Request::read(&join.request) {
            Ok(request) => request,
            Err(_) => return failed(400, "this is not a signing request"),
        };
        if let Some(proof) = &join.proof {
            let psk = read_psk(&self.psk)?;
            let exchange = Exchange {
                ca: &ca.der,
                host_nonce: &proof.host_nonce,
                server_nonce: &proof.server_nonce,
            };
            let right = is_nonce(&proof.host_nonce)
                && self.is_ours(&proof.server_nonce, &proof.host_nonce)
                && psk.is_some_and(|psk| {
                    psk.is_host(&exchange, &request.public_key(), &join.name, &proof.proof)
                })
                && self.use_up(&proof.server_nonce);
            if !right {
                complain!("{} {from} used a wrong pre-shared key", output::warning());
                let by = db::By {
                    who: name.clone(),
                    way: format!("from {from}"),
                };
                db.happened(&by, db::WRONG_PSK, "", "")?;
                return failed(
                    403,
                    "the pre-shared key is not right, or this took too long",
                );
            }
        }
        let trusted = join.proof.is_some();
        let answer = db.ask(&db::Request {
            name: &name,
            key: &request.key_hash(),
            address: &owner(from).to_string(),
            trusted,
        })?;
        let fingerprint = caravel_protocol::messages::Fingerprint::of(&request.public_key());
        Ok(match answer {
            Answer::Joined { id, name, new } => {
                if new {
                    say!("{name} joined with the pre-shared key, from {from}");
                }
                let certificate = ca.sign_host(&request, &id)?;
                Outcome::Yes(Joined::Joined { name, certificate })
            }
            Answer::Waiting { taken, new } => {
                if new {
                    // Also with the key, as names are not free either.
                    self.tries.count(owner(from));
                    let instead = if taken {
                        ", in place of the host with that name"
                    } else {
                        ""
                    };
                    say!("{name} asks to join{instead}, from {from}, fingerprint {fingerprint}");
                }
                Outcome::Yes(Joined::Waiting {
                    taken: taken && trusted,
                })
            }
            Answer::Refused => Outcome::Yes(Joined::Refused),
            Answer::Full => {
                return failed(503, "too many hosts wait for approval; try again later");
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use caravel_protocol::messages::Proof;
    use rcgen::{CertificateParams, PublicKeyData};

    use super::*;

    struct Setup {
        _dir: tempfile::TempDir,
        ca: Ca,
        db: Db,
        psk: Psk,
        joining: Joining,
    }

    const FROM: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    fn setup() -> Setup {
        output::silence();
        let dir = tempfile::TempDir::new().unwrap();
        let ca = Ca::create(dir.path()).unwrap();
        let psk = Psk::generate(ca.fingerprint()).unwrap();
        fs::write(dir.path().join("psk"), psk.text()).unwrap();
        Setup {
            db: Db::open(&dir.path().join("x.db"), true).unwrap(),
            joining: Joining::new(dir.path().join("psk")).unwrap(),
            ca,
            psk,
            _dir: dir,
        }
    }

    impl Setup {
        /// A host that starts to join, and what it would send.
        fn request(&self, psk: &Psk, name: &str) -> Join {
            let key = caravel_protocol::messages::new_key().unwrap();
            let host_nonce = nonce().unwrap();
            let started = self.joining.start(&self.ca, &host_nonce).unwrap().unwrap();
            let exchange = Exchange {
                ca: &self.ca.der,
                host_nonce: &host_nonce,
                server_nonce: &started.nonce,
            };
            let proof = psk.prove_host(&exchange, &key.subject_public_key_info(), name);
            let request = CertificateParams::default()
                .serialize_request(&key)
                .unwrap();
            Join {
                name: name.into(),
                request: request.pem().unwrap(),
                proof: Some(Proof {
                    proof,
                    server_nonce: started.nonce.clone(),
                    host_nonce,
                }),
            }
        }

        fn join(&self, join: &Join) -> Result<Joined, u16> {
            match self.joining.join(&self.ca, &self.db, FROM, join).unwrap() {
                Outcome::Yes(joined) => Ok(joined),
                Outcome::No(No(status, _)) => Err(status),
            }
        }
    }

    #[test]
    fn a_proof_works_once_for_one_host() {
        let s = setup();
        let join = s.request(&s.psk, "web1");
        // Someone who saw it, and puts in a key or a name of their own.
        let mut stolen = s.request(&s.psk, "evil");
        stolen.proof = s.request(&s.psk, "web1").proof;
        assert_eq!(s.join(&stolen), Err(403));
        let mut renamed = s.request(&s.psk, "web1");
        renamed.name = "web2".into();
        assert_eq!(s.join(&renamed), Err(403));

        assert!(matches!(s.join(&join), Ok(Joined::Joined { .. })));
        assert_eq!(s.join(&join), Err(403), "replayed");
        assert_eq!(s.db.hosts().unwrap().len(), 1);
    }

    #[test]
    fn nonces_must_be_fresh_and_ours() {
        let s = setup();
        let mut old = s.request(&s.psk, "web1");
        let proof = old.proof.as_mut().unwrap();
        let theirs = proof.host_nonce.clone();
        assert!(s.joining.is_ours(&proof.server_nonce, &theirs));
        assert!(!s.joining.is_ours(&proof.server_nonce, &nonce().unwrap()));
        let other = Joining::new("x".into()).unwrap();
        assert!(
            !other.is_ours(&proof.server_nonce, &theirs),
            "from before a restart"
        );
        for wrong in ["", "0", "0..", "x.y.z", "0.a.b"] {
            assert!(!s.joining.is_ours(wrong, &theirs));
        }
        let from_the_future = s.joining.sign_nonce(1000, "a", &theirs);
        assert!(
            !s.joining
                .is_ours(&format!("1000.a.{from_the_future}"), &theirs)
        );
        let mut late = Joining::new("x".into()).unwrap();
        let nonce = late.server_nonce(&theirs).unwrap();
        assert!(late.is_ours(&nonce, &theirs));
        late.started = Instant::now().checked_sub(Duration::from_secs(61)).unwrap();
        assert!(!late.is_ours(&nonce, &theirs));
    }

    #[test]
    fn a_wrong_key_does_not_get_in_nor_wait() {
        let s = setup();
        let wrong = Psk::generate(s.ca.fingerprint()).unwrap();
        for _ in 0..TRIES {
            assert!(!s.joining.is_blocked(FROM));
            assert_eq!(s.join(&s.request(&wrong, "web1")), Err(403));
        }
        assert!(s.joining.is_blocked(FROM));
        assert!(s.db.hosts().unwrap().is_empty());
        // A new key counts from now on.
        let old = s.request(&s.psk, "web1");
        fs::write(&s.joining.psk, wrong.text()).unwrap();
        assert_eq!(s.join(&old), Err(403));
        assert!(matches!(
            s.join(&s.request(&wrong, "web1")),
            Ok(Joined::Joined { .. })
        ));
        // And without one, the queue is the only way.
        fs::remove_file(&s.joining.psk).unwrap();
        let started = s.joining.start(&s.ca, &nonce().unwrap()).unwrap().unwrap();
        assert_eq!(started.proof, "");
        assert_eq!(s.join(&s.request(&wrong, "web2")), Err(403));
        let mut plain = s.request(&wrong, "web2");
        plain.proof = None;
        assert_eq!(s.join(&plain), Ok(Joined::Waiting { taken: false }));
    }

    #[test]
    fn a_taken_name_is_only_mentioned_to_those_with_the_key() {
        let s = setup();
        s.join(&s.request(&s.psk, "web1")).unwrap();
        assert_eq!(
            s.join(&s.request(&s.psk, "web1")),
            Ok(Joined::Waiting { taken: true })
        );
        let mut stranger = s.request(&s.psk, "web1");
        stranger.proof = None;
        assert_eq!(s.join(&stranger), Ok(Joined::Waiting { taken: false }));
        assert_eq!(
            s.db.named("web1")
                .unwrap()
                .iter()
                .filter(|h| h.replaces)
                .count(),
            2
        );
    }
}
