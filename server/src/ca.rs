//! The CA of the server. It signs certificates for hosts, and for the server itself, which cannot
//! be used in each other's place.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use caravel_protocol::messages::{Fingerprint, KEYS, new_key, sha256};
use caravel_protocol::output;
use rcgen::{
    BasicConstraints, CertificateParams, CertificateSigningRequestParams, DnType,
    ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose, PublicKeyData, SanType,
    SerialNumber,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};
use time::{Duration, OffsetDateTime};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

const CERTIFICATE: &str = "ca.pem";
const KEY: &str = "ca.key";

/// A host replaces its certificate every month, so this is how long it may be off.
const HOST_DAYS: i64 = 365;
/// The server makes itself a new one when it starts, and every day.
const SERVER_DAYS: i64 = 90;
const CA_DAYS: i64 = 3650;

pub struct Ca {
    pub pem: String,
    pub der: CertificateDer<'static>,
    issuer: Issuer<'static, KeyPair>,
}

/// Valid from yesterday, as clocks differ.
fn valid_for(params: &mut CertificateParams, days: i64) {
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(days);
}

fn serial() -> SerialNumber {
    SerialNumber::from_slice(uuid::Uuid::new_v4().as_bytes())
}

impl Ca {
    pub fn exists(dir: &Path) -> bool {
        dir.join(CERTIFICATE).exists()
    }

    /// Make a new CA. It must not replace one: every host would have to join again.
    pub fn create(dir: &Path) -> Result<Self> {
        let key = new_key()?;
        let mut params = CertificateParams::default();
        valid_for(&mut params, CA_DAYS);
        params.serial_number = Some(serial());
        // It signs certificates of hosts and servers, and no other CAs.
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        params
            .distinguished_name
            .push(DnType::CommonName, "Caravel CA");
        let certificate = params.self_signed(&key)?;
        output::create_file(&dir.join(KEY), key.serialize_pem().as_bytes(), 0o600)?;
        output::create_file(&dir.join(CERTIFICATE), certificate.pem().as_bytes(), 0o600)?;
        Self::read(dir)
    }

    pub fn read(dir: &Path) -> Result<Self> {
        let read = |name| {
            let path = dir.join(name);
            let text = fs::read_to_string(&path);
            text.with_context(|| {
                format!("reading {}; `caravel-server init` makes it", path.display())
            })
        };
        let pem = read(CERTIFICATE)?;
        let der = CertificateDer::from_pem_slice(pem.as_bytes());
        let der = der.map_err(|e| anyhow!("reading {CERTIFICATE}: {e}"))?;
        let key = KeyPair::from_pem(&read(KEY)?).with_context(|| format!("reading {KEY}"))?;
        let issuer = Issuer::from_ca_cert_der(&der, key)?;
        Ok(Self { pem, der, issuer })
    }

    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::of(&self.der)
    }

    pub fn valid_until(&self) -> Result<OffsetDateTime> {
        let (_, certificate) = X509Certificate::from_der(&self.der)?;
        Ok(certificate.validity().not_after.to_datetime())
    }

    /// A certificate for a host: with the key that it asks for, and nothing else of the request.
    pub fn sign_host(&self, request: &Request, id: &str) -> Result<String> {
        let mut params = CertificateParams::default();
        valid_for(&mut params, HOST_DAYS);
        params.serial_number = Some(serial());
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        params.subject_alt_names = vec![SanType::URI(format!("{HOST_ID}{id}").try_into()?)];
        params
            .distinguished_name
            .push(DnType::CommonName, "Caravel host");
        Ok(params.signed_by(&request.0.public_key, &self.issuer)?.pem())
    }

    /// How the server talks TLS: 1.3 only, with a new key and certificate for itself. A host may come
    /// without a certificate, to join, but not with a bad one.
    pub fn tls(&self, names: &[String]) -> Result<ServerConfig> {
        let key = new_key()?;
        let mut params = CertificateParams::new(names)?;
        valid_for(&mut params, SERVER_DAYS);
        params.serial_number = Some(serial());
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params
            .distinguished_name
            .push(DnType::CommonName, "Caravel server");
        let certificate = params.signed_by(&key, &self.issuer)?;
        let key = PrivateKeyDer::try_from(key.serialize_der()).map_err(|e| anyhow!("{e}"))?;

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(self.der.clone())?;
        let hosts = WebPkiClientVerifier::builder_with_provider(roots.into(), provider.clone());
        let hosts = hosts.allow_unauthenticated().build()?;
        Ok(ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_client_cert_verifier(hosts)
            .with_single_cert(vec![certificate.der().clone()], key)?)
    }
}

/// What comes before the ID of a host in its certificate.
const HOST_ID: &str = "caravel:host:";

/// The ID and the hash of the key in a certificate that TLS has checked.
pub fn whose(certificate: &CertificateDer) -> Result<(String, String)> {
    let (_, certificate) = X509Certificate::from_der(certificate)?;
    let names = certificate.subject_alternative_name()?;
    let names = names
        .map(|n| n.value.general_names.as_slice())
        .unwrap_or_default();
    let id = names.iter().find_map(|name| match name {
        GeneralName::URI(uri) => uri.strip_prefix(HOST_ID),
        _ => None,
    });
    let id = id.context("the certificate holds no ID")?;
    Ok((id.into(), hash(certificate.public_key().raw)))
}

/// Under which a public key is stored. A [`Fingerprint`] is its first half.
fn hash(public_key: &[u8]) -> String {
    sha256(public_key)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A signing request, of which the signature was checked: whoever made it has the private key.
pub struct Request(CertificateSigningRequestParams);

impl Request {
    pub fn read(pem: &str) -> Result<Self> {
        let request = CertificateSigningRequestParams::from_pem(pem)
            .map_err(|e| anyhow!("bad signing request: {e}"))?;
        // The only kind that hosts make.
        // The algorithm is that of the signature, so the key must also have the right form.
        let raw = request.public_key.der_bytes();
        if request.public_key.algorithm() != KEYS || raw.len() != 65 || raw[0] != 4 {
            bail!("bad signing request: the key must be ECDSA P-256");
        }
        Ok(Self(request))
    }

    pub fn public_key(&self) -> Vec<u8> {
        self.0.public_key.subject_public_key_info()
    }

    pub fn key_hash(&self) -> String {
        hash(&self.public_key())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(params: CertificateParams) -> String {
        let key = new_key().unwrap();
        params.serialize_request(&key).unwrap().pem().unwrap()
    }

    #[test]
    fn a_host_gets_nothing_that_it_asks_for_but_its_key() {
        let dir = tempfile::TempDir::new().unwrap();
        let ca = Ca::create(dir.path()).unwrap();
        assert!(Ca::create(dir.path()).is_err(), "replaced the CA");
        let mut greedy = CertificateParams::new(vec!["caravel.example.org".into()]).unwrap();
        greedy.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        greedy.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let request = Request::read(&request(greedy)).unwrap();
        let pem = ca.sign_host(&request, "x").unwrap();
        let der = CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
        assert_eq!(whose(&der).unwrap(), ("x".into(), request.key_hash()));
        let (_, certificate) = X509Certificate::from_der(&der).unwrap();
        assert!(!certificate.is_ca());
        let usage = certificate.extended_key_usage().unwrap().unwrap().value;
        assert!(usage.client_auth && !usage.server_auth);
        assert!(
            !certificate
                .key_usage()
                .unwrap()
                .unwrap()
                .value
                .key_cert_sign()
        );
        assert!(!format!("{:?}", certificate.subject_alternative_name()).contains("example"));
    }

    #[test]
    fn a_request_must_be_signed_by_its_key() {
        let mut der = pem_bytes(&request(CertificateParams::default()));
        Request::read(&pem(&der)).unwrap();
        *der.last_mut().unwrap() ^= 1;
        assert!(Request::read(&pem(&der)).is_err());
        assert!(Request::read("rubbish").is_err());
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
        let other = CertificateParams::default()
            .serialize_request(&key)
            .unwrap();
        assert!(Request::read(&other.pem().unwrap()).is_err());
    }

    fn pem_bytes(pem: &str) -> Vec<u8> {
        let request =
            rustls::pki_types::CertificateSigningRequestDer::from_pem_slice(pem.as_bytes());
        request.unwrap().to_vec()
    }

    fn pem(der: &[u8]) -> String {
        use base64::Engine as _;
        let text = base64::engine::general_purpose::STANDARD.encode(der);
        format!("-----BEGIN CERTIFICATE REQUEST-----\n{text}\n-----END CERTIFICATE REQUEST-----\n")
    }
}
