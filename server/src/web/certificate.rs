//! The certificate of the web GUI: that of the admin, or one that the server makes.
//!
//! Its own one is not of the CA for hosts, and stays the same, so that a browser that was told to
//! accept it does not ask again.

use std::fs;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use caravel_protocol::messages::{new_key, sha256};
use caravel_protocol::output;
use rcgen::{CertificateParams, DnType, ExtendedKeyUsagePurpose, KeyUsagePurpose};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use time::{Duration, OffsetDateTime};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

use crate::settings::Settings;

const DAYS: i64 = 365;
/// A new one is made when the old one has less than this left.
const LEFT: i64 = 30;

/// How people compare certificates: `AB:CD:...`, as browsers show it.
pub fn fingerprint(certificate: &CertificateDer) -> String {
    let bytes: Vec<String> = sha256(certificate)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    bytes.join(":")
}

/// Whether a certificate is for these names, and has some time left.
fn is_good(certificate: &CertificateDer, names: &[String]) -> bool {
    let Ok((_, certificate)) = X509Certificate::from_der(certificate) else {
        return false;
    };
    let until = certificate.validity().not_after.to_datetime();
    let Ok(Some(there)) = certificate.subject_alternative_name() else {
        return false;
    };
    let there: Vec<String> = (there.value.general_names.iter())
        .filter_map(|name| match name {
            GeneralName::DNSName(name) => Some(name.to_string()),
            GeneralName::IPAddress(bytes) => match bytes.len() {
                4 => <[u8; 4]>::try_from(*bytes)
                    .ok()
                    .map(|b| std::net::IpAddr::from(b).to_string()),
                _ => <[u8; 16]>::try_from(*bytes)
                    .ok()
                    .map(|b| std::net::IpAddr::from(b).to_string()),
            },
            _ => None,
        })
        .collect();
    let tidy = |name: &String| match name.parse::<std::net::IpAddr>() {
        Ok(address) => address.to_string(),
        Err(_) => name.clone(),
    };
    until - OffsetDateTime::now_utc() > Duration::days(LEFT)
        && there == names.iter().map(tidy).collect::<Vec<_>>()
}

/// The one that the server makes, from its folder. Makes it if there is none that is good.
pub fn own(settings: &Settings) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>)> {
    // Both in one file, so that they always fit together.
    let file = settings.state_dir.join("web.pem");
    if let Ok(text) = fs::read(&file)
        && let Ok(certificate) = CertificateDer::from_pem_slice(&text)
        && let Ok(key) = PrivateKeyDer::from_pem_slice(&text)
        && is_good(&certificate, &settings.names)
    {
        return Ok((certificate, key));
    }
    let key = new_key()?;
    let mut params = CertificateParams::new(settings.names.clone())?;
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(1);
    params.not_after = now + Duration::days(DAYS);
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params
        .distinguished_name
        .push(DnType::CommonName, "Caravel web GUI");
    let certificate = params.self_signed(&key)?;
    let text = certificate.pem() + &key.serialize_pem();
    output::write_file(&file, text.as_bytes(), 0o600)?;
    let key = PrivateKeyDer::try_from(key.serialize_der()).map_err(|e| anyhow!("{e}"))?;
    Ok((certificate.der().clone(), key))
}

/// How the web GUI talks TLS: 1.3 only, which every current browser has.
pub fn tls(settings: &Settings) -> Result<ServerConfig> {
    let (chain, key) = match (&settings.web.cert, &settings.web.key) {
        (Some(cert), Some(key)) => {
            let reading = |path: &std::path::Path| format!("reading {}", path.display());
            let text = fs::read(cert).with_context(|| reading(cert))?;
            let chain: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(&text).collect();
            let chain = chain
                .map_err(|e| anyhow!("{e}"))
                .with_context(|| reading(cert))?;
            // The message of the error never has the key in it.
            let text = fs::read(key).with_context(|| reading(key))?;
            let secret = PrivateKeyDer::from_pem_slice(&text);
            (
                chain,
                secret.map_err(|_| anyhow!("{} holds no private key", key.display()))?,
            )
        }
        _ => {
            let (certificate, key) = own(settings)?;
            (vec![certificate], key)
        }
    };
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .context("using the certificate of the web GUI")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_own_certificate_stays_until_the_names_change() {
        let dir = tempfile::TempDir::new().unwrap();
        let settings = |names: &str| {
            Settings::parse(&format!("names = {names}\nstate_dir = {:?}", dir.path())).unwrap()
        };
        let print = |names| fingerprint(&own(&settings(names)).unwrap().0);
        let one = print("[\"a.example\", \"10.0.0.1\", \"::1\"]");
        assert_eq!(one, print("[\"a.example\", \"10.0.0.1\", \"::1\"]"));
        assert_eq!(one.len(), 95);
        assert_ne!(one, print("[\"b.example\"]"));
        tls(&settings("[\"b.example\"]")).unwrap();
        fs::write(dir.path().join("web.pem"), "rubbish").unwrap();
        tls(&settings("[\"b.example\"]")).unwrap();
    }
}
