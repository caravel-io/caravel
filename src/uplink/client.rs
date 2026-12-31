//! Requests to `caravel-server`.

use std::fs::File;
use std::io::{Read, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use caravel_protocol::messages::{self, AccessToken, IDLE, MOST_FOR_JOINING, Problem};
use flate2::read::GzDecoder;
use rustls::CertificateError;
use rustls::pki_types::pem::PemObject;
use serde::Serialize;
use serde::de::DeserializeOwned;
use ureq::http::Response;
use ureq::tls::{Certificate, ClientCert, PrivateKey, RootCerts, TlsConfig};
use ureq::typestate::WithBody;
use ureq::{Body, RequestBuilder, SendBody};

use super::identity::Identity;
use crate::config::Server;

/// For one request, with its answer.
const USUAL: Duration = Duration::from_secs(60);
/// The same with a module.
const TRANSFER: Duration = messages::TRANSFER.saturating_add(USUAL);

/// Why there is no answer to work with.
#[derive(Debug)]
pub enum Failure {
    Unreachable(String),
    /// The server said no, with an HTTP status.
    Refused(u16, String),
}

impl std::error::Error for Failure {}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Unreachable(why) | Self::Refused(_, why)) = self;
        f.write_str(why)
    }
}

impl From<anyhow::Error> for Failure {
    fn from(e: anyhow::Error) -> Self {
        Self::Unreachable(format!("{e:#}"))
    }
}

/// How the server proves itself.
pub enum Trust<'a> {
    /// Not at all. Only to ask for its CA, which is then checked.
    Nobody,
    /// It has a certificate of this CA.
    Ca(&'a str),
    /// The same, and this host shows its own certificate.
    Joined(&'a Identity),
}

pub struct Client {
    agent: ureq::Agent,
    base: String,
}

impl Client {
    pub fn new(server: &Server, trust: Trust) -> anyhow::Result<Self> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = TlsConfig::builder().unversioned_rustls_crypto_provider(provider);
        let root = |ca: &str| -> anyhow::Result<RootCerts> {
            // The very bytes that `check_server` looked at, whatever else the text holds.
            let ca = der(ca).context("reading the server's CA")?;
            Ok(RootCerts::new_with_certs(&[
                Certificate::from_der(&ca).to_owned()
            ]))
        };
        let tls = match trust {
            Trust::Nobody => tls.disable_verification(true),
            Trust::Ca(ca) => tls.root_certs(root(ca)?),
            Trust::Joined(identity) => {
                let certificate = identity.certificate.as_deref().unwrap_or_default();
                let certificate = Certificate::from_pem(certificate.as_bytes())?;
                let key = PrivateKey::from_pem(identity.key.as_bytes())?;
                let ours = ClientCert::new_with_certs(&[certificate], key);
                tls.root_certs(root(&identity.ca)?).client_cert(Some(ours))
            }
        };
        let agent = ureq::Agent::config_builder()
            .tls_config(tls.build())
            .https_only(true)
            // Straight to the server. ureq would look for a proxy in the environment, which only a
            // shell has, and not the agent.
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .max_idle_age(IDLE / 2)
            .build()
            .new_agent();
        Ok(Self {
            agent,
            base: format!("https://{}/v1", server.address()),
        })
    }

    pub fn ask<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, Failure> {
        let body = serde_json::to_vec(body).map_err(anyhow::Error::from)?;
        read(&self.post(path, &body)?)
    }

    /// Ask as someone with an access token, for an answer of up to so many bytes.
    pub fn ask_with<T: DeserializeOwned>(
        &self,
        token: &AccessToken,
        path: &str,
        body: &impl Serialize,
        most: u64,
    ) -> Result<T, Failure> {
        let body = serde_json::to_vec(body).map_err(anyhow::Error::from)?;
        read(&self.send(path, &body, Some(token), most)?)
    }

    /// The same for an answer that is compressed, which may not be larger than that when it is unpacked either.
    pub fn ask_packed<T: DeserializeOwned>(
        &self,
        token: &AccessToken,
        path: &str,
        body: &impl Serialize,
        most: u64,
    ) -> Result<T, Failure> {
        let body = serde_json::to_vec(body).map_err(anyhow::Error::from)?;
        let answer = self.request(path, Some(token), USUAL).send(&body[..]);
        let mut answer = answer.map_err(|e| Failure::Unreachable(explain(&e)))?;
        if !answer.status().is_success() {
            return Err(refused(&mut answer));
        }
        let packed = answer.body_mut().with_config().limit(most).reader();
        let mut text = String::new();
        let size = GzDecoder::new(packed)
            .take(most + 1)
            .read_to_string(&mut text);
        let size = size.map_err(|e| Failure::Unreachable(format!("reading the answer: {e}")))?;
        if size as u64 > most {
            return Err(anyhow::anyhow!("the server sent more than {most} bytes").into());
        }
        read(&text)
    }

    /// Ask with an access token, or with what the connection shows. Everything is small.
    pub fn ask_as<T: DeserializeOwned>(
        &self,
        token: Option<&AccessToken>,
        path: &str,
        body: &[u8],
    ) -> Result<T, Failure> {
        read(&self.send(path, body, token, 4 * MOST_FOR_JOINING as u64)?)
    }

    /// Download into a new file, of at most so many bytes.
    pub fn download(
        &self,
        token: Option<&AccessToken>,
        path: &str,
        body: &[u8],
        most: u64,
        to: &Path,
    ) -> Result<(), Failure> {
        let answer = self.request(path, token, TRANSFER).send(body);
        write(answer, most, to)
    }

    /// The same for what has an address of its own, and is asked for without a body.
    pub fn fetch(&self, path: &str, most: u64, to: &Path) -> Result<(), Failure> {
        let request = self.agent.get(format!("{}/{path}", self.base));
        let request = request.config().timeout_global(Some(TRANSFER)).build();
        write(request.call(), most, to)
    }

    /// Send something large.
    pub fn upload<T: DeserializeOwned>(
        &self,
        token: Option<&AccessToken>,
        path: &str,
        body: &mut dyn Read,
    ) -> Result<T, Failure> {
        let mut answer = self
            .request(path, token, TRANSFER)
            .send(SendBody::from_reader(body))
            .map_err(|e| Failure::Unreachable(explain(&e)))?;
        read(&text(&mut answer, 4 * MOST_FOR_JOINING as u64)?)
    }

    /// Say that this host is there.
    pub fn hello(&self) -> Result<(), Failure> {
        self.post("hello", b"").map(drop)
    }

    /// Send a report, compressed.
    pub fn report(&self, report: &[u8]) -> Result<(), Failure> {
        self.post("reports", report).map(drop)
    }

    fn post(&self, path: &str, body: &[u8]) -> Result<String, Failure> {
        self.send(path, body, None, 4 * MOST_FOR_JOINING as u64)
    }

    fn send(
        &self,
        path: &str,
        body: &[u8],
        token: Option<&AccessToken>,
        limit: u64,
    ) -> Result<String, Failure> {
        let answer = self.request(path, token, USUAL).send(body);
        let mut answer = answer.map_err(|e| Failure::Unreachable(explain(&e)))?;
        text(&mut answer, limit)
    }

    fn request(
        &self,
        path: &str,
        token: Option<&AccessToken>,
        time: Duration,
    ) -> RequestBuilder<WithBody> {
        let mut request = self.agent.post(format!("{}/{path}", self.base));
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {}", token.secret));
        }
        request.config().timeout_global(Some(time)).build()
    }
}

/// Write an answer that is a success to a new file, of at most so many bytes.
fn write(answer: Result<Response<Body>, ureq::Error>, most: u64, to: &Path) -> Result<(), Failure> {
    let mut answer = answer.map_err(|e| Failure::Unreachable(explain(&e)))?;
    if !answer.status().is_success() {
        return Err(refused(&mut answer));
    }
    let context = || format!("writing {}", to.display());
    let mut file = File::create_new(to).with_context(context)?;
    let mut from = answer.body_mut().as_reader().take(most + 1);
    let mut buffer = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        let n = from.read(&mut buffer);
        let n = n.map_err(|e| Failure::Unreachable(format!("the download ended early: {e}")))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        file.write_all(&buffer[..n]).with_context(context)?;
    }
    match size > most {
        true => Err(anyhow::anyhow!("the server sent more than {most} bytes").into()),
        false => Ok(file.sync_all().with_context(context)?),
    }
}

/// The text of an answer that is a success.
fn text(answer: &mut Response<Body>, limit: u64) -> Result<String, Failure> {
    if !answer.status().is_success() {
        return Err(refused(answer));
    }
    let text = answer.body_mut().with_config().limit(limit);
    let text = text.read_to_string();
    text.map_err(|e| Failure::Unreachable(explain(&e)))
}

fn refused(answer: &mut Response<Body>) -> Failure {
    let status = answer.status().as_u16();
    let limit = 4 * MOST_FOR_JOINING as u64;
    let text = answer.body_mut().with_config().limit(limit);
    let text = text.read_to_string().unwrap_or_default();
    let problem = serde_json::from_str::<Problem>(&text).map(|p| p.error);
    // It goes to a log and a terminal, and may not be from our server.
    let problem = problem.unwrap_or_else(|_| format!("HTTP status {status}"));
    Failure::Refused(status, crate::output::plain(&problem, 300))
}

fn read<T: DeserializeOwned>(answer: &str) -> Result<T, Failure> {
    let answer = serde_json::from_str(answer);
    Ok(answer.context("the server gave an answer that this version does not understand")?)
}

/// Say what went wrong with a connection, where the usual message would not help.
fn explain(error: &ureq::Error) -> String {
    let inside = match error {
        ureq::Error::Rustls(e) => Some(e),
        ureq::Error::Io(e) => e.get_ref().and_then(|e| e.downcast_ref()),
        _ => None,
    };
    let explained = inside.and_then(explain_tls);
    explained.unwrap_or_else(|| match error {
        ureq::Error::Io(e) => e.to_string(),
        e => e.to_string(),
    })
}

/// The same for TLS alone, if there is more to say about it.
pub fn explain_tls(error: &rustls::Error) -> Option<String> {
    let rustls::Error::InvalidCertificate(e) = error else {
        return None;
    };
    Some(match e {
        CertificateError::UnknownIssuer | CertificateError::BadSignature => {
            "this is another server than the one this host knows, as it has another CA".into()
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "the server has no certificate for this name; `names` in its server.toml lists them"
                .into()
        }
        CertificateError::Expired
        | CertificateError::ExpiredContext { .. }
        | CertificateError::NotValidYet
        | CertificateError::NotValidYetContext { .. } => {
            "the certificate of the server is not valid now; is the clock of this host right?"
                .into()
        }
        e => format!("the certificate of the server is not good: {e:?}"),
    })
}

/// The one certificate in a PEM text, as DER.
pub fn der(pem: &str) -> anyhow::Result<Vec<u8>> {
    let certificate = rustls::pki_types::CertificateDer::from_pem_slice(pem.as_bytes());
    let certificate = certificate.map_err(|_| anyhow::anyhow!("this is not a certificate"))?;
    Ok(certificate.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_clock_is_explained() {
        for error in [CertificateError::Expired, CertificateError::NotValidYet] {
            let error = rustls::Error::InvalidCertificate(error);
            let error = std::io::Error::other(error);
            assert!(explain(&ureq::Error::Io(error)).contains("is the clock of this host right?"));
        }
    }

    #[test]
    fn only_the_first_certificate_of_a_text_counts() {
        let certificate = || {
            let key = caravel_protocol::messages::new_key().unwrap();
            let params = rcgen::CertificateParams::default();
            params.self_signed(&key).unwrap()
        };
        let (one, two) = (certificate(), certificate());
        assert_eq!(der(&(one.pem() + &two.pem())).unwrap(), one.der().to_vec());
        assert!(der("rubbish").is_err());
    }
}
