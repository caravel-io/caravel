//! What a host has to show to its server. It is all in one file, so that its parts always belong
//! together.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{Fingerprint, Renew, Renewed, new_key};
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use super::client::{Client, Failure};
use super::outbox;
use crate::command;
use crate::output;
use crate::state::{self, Lock};
use crate::time::now;

/// A certificate is valid for a year, and replaced after this.
const RENEW_AFTER: time::Duration = time::Duration::days(30);

#[derive(Serialize, Deserialize, Clone)]
pub struct Identity {
    /// What this host is called, or asks to be.
    pub name: String,
    /// The certificate of the server's CA, which was checked.
    pub ca: String,
    /// The private key, which never leaves this host.
    pub key: String,
    /// `None` until the host has joined.
    pub certificate: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub certified_at: OffsetDateTime,
    /// The machine that this belongs to, if it has a number of its own.
    hardware: Option<String>,
}

/// Held while the identity is used or changed, as `caravel agent enroll` and the agent both do.
pub fn lock(state: &Path) -> Result<Lock> {
    for _ in 0..600 {
        if let Some(lock) = Lock::only(state, "identity.lock")? {
            return Ok(lock);
        }
        command::pause(Duration::from_millis(200))?;
    }
    bail!("the agent is busy with the server; try again later")
}

impl Identity {
    pub fn file(state: &Path) -> PathBuf {
        state::file(state, "identity.json")
    }

    pub fn read(state: &Path) -> Result<Option<Self>> {
        state::read(&Self::file(state))
    }

    pub fn save(&self, state: &Path) -> Result<()> {
        output::write_file(&Self::file(state), &serde_json::to_vec_pretty(self)?, 0o600)
    }

    /// A new one that has not joined yet.
    pub fn new(name: String, ca: String) -> Result<Self> {
        Ok(Self {
            name,
            ca,
            key: new_key()?.serialize_pem(),
            certificate: None,
            certified_at: now(),
            hardware: hardware(),
        })
    }

    pub fn public_key(&self) -> Result<Vec<u8>> {
        use rcgen::PublicKeyData as _;
        let key = KeyPair::from_pem(&self.key).context("reading the key of this host")?;
        Ok(key.subject_public_key_info())
    }

    pub fn fingerprint(&self) -> Result<Fingerprint> {
        Ok(Fingerprint::of(&self.public_key()?))
    }

    /// Accept a certificate for the key of this host.
    pub fn certify(&mut self, certificate: String) -> Result<()> {
        check(&self.key, &certificate)?;
        self.certificate = Some(certificate);
        self.certified_at = now();
        Ok(())
    }

    /// Whether this file came here with a copied disk.
    pub fn is_of_another_machine(&self) -> bool {
        differs(self.hardware.as_deref(), hardware().as_deref())
    }

    /// Start again, as another host. The CA is still the right one. The reports are of the machine
    /// that the disk was copied from.
    pub fn anew(&self, state: &Path) -> Result<Self> {
        let name = super::enroll::own_name().unwrap_or_else(|_| self.name.clone());
        let new = Self::new(name, self.ca.clone())?;
        if outbox(state).exists() {
            fs::remove_dir_all(outbox(state)).context("emptying the outbox")?;
        }
        new.save(state)?;
        Ok(new)
    }

    /// Whether it is time for a new certificate.
    pub fn is_due(&self) -> bool {
        let age = OffsetDateTime::now_utc() - self.certified_at;
        // A clock that was set back must not put it off for ever.
        age > RENEW_AFTER || age < -RENEW_AFTER
    }

    /// Get a certificate for a new key. The server accepts the old one until it has seen the new
    /// one, so this may fail at any point.
    pub fn renew(&mut self, state: &Path, client: &Client) -> Result<(), Failure> {
        let mut new = Self {
            hardware: self.hardware.clone(),
            ..Self::new(self.name.clone(), self.ca.clone())?
        };
        let request = new.request()?;
        let Renewed { certificate } = client.ask("renew", &Renew { request })?;
        new.certify(certificate)?;
        new.save(state)?;
        *self = new;
        Ok(())
    }

    /// A signing request. It holds nothing but the key, as the server decides all the rest.
    pub fn request(&self) -> Result<String> {
        let key = KeyPair::from_pem(&self.key).context("reading the key of this host")?;
        Ok(CertificateParams::default()
            .serialize_request(&key)?
            .pem()?)
    }
}

/// Whether the certificate is for this key.
fn check(key: &str, certificate: &str) -> Result<()> {
    let wrong = || anyhow::anyhow!("the server sent a certificate that is not for this host");
    let certificate =
        CertificateDer::from_pem_slice(certificate.as_bytes()).map_err(|_| wrong())?;
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).map_err(|_| wrong())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    CertifiedKey::from_der(vec![certificate], key, &provider)
        .and_then(|pair| pair.keys_match())
        .map_err(|_| wrong())
}

/// The number that the firmware gives this machine. Only root can read it.
fn hardware() -> Option<String> {
    let uuid = fs::read_to_string("/sys/class/dmi/id/product_uuid").ok()?;
    let uuid = uuid.trim().to_lowercase();
    // What firmware says that has no number.
    let empty = uuid.chars().all(|c| "0-".contains(c)) || uuid.chars().all(|c| "f-".contains(c));
    (!empty).then_some(uuid)
}

/// Two known numbers that differ. If one is missing there is no telling, and a host should not lose
/// its place for that.
fn differs(then: Option<&str>, now: Option<&str>) -> bool {
    matches!((then, now), (Some(then), Some(now)) if then != now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_known_other_machine_counts() {
        assert!(differs(Some("a"), Some("b")));
        assert!(!differs(Some("a"), Some("a")));
        assert!(!differs(None, Some("a")) && !differs(Some("a"), None));
    }

    #[test]
    fn a_certificate_must_be_for_the_key() {
        let mut one = Identity::new("a".into(), String::new()).unwrap();
        let other = new_key().unwrap();
        let certificate =
            |key: &KeyPair| CertificateParams::default().self_signed(key).unwrap().pem();
        assert!(one.certify(certificate(&other)).is_err());
        assert!(one.certify("rubbish".into()).is_err());
        assert!(one.certificate.is_none());
        one.certify(certificate(&KeyPair::from_pem(&one.key).unwrap()))
            .unwrap();
        assert!(!one.is_due());
        one.certified_at -= time::Duration::days(31);
        assert!(one.is_due());
    }

    #[test]
    fn a_copied_disk_gets_a_new_key_and_loses_the_reports() {
        let state = tempfile::TempDir::new().unwrap();
        fs::create_dir_all(state.path().join("state")).unwrap();
        fs::create_dir_all(outbox(state.path())).unwrap();
        fs::write(outbox(state.path()).join("1.gz"), "").unwrap();
        let mut old = Identity::new("a".into(), "ca".into()).unwrap();
        old.certificate = Some("x".into());
        let new = old.anew(state.path()).unwrap();
        assert!(new.key != old.key && new.certificate.is_none() && new.ca == "ca");
        assert_eq!(Identity::read(state.path()).unwrap().unwrap().key, new.key);
        assert!(!outbox(state.path()).exists());
    }
}
