//! Signing in through a provider that speaks OpenID Connect, such as Keycloak or Entra ID. What it has to hold out
//! against is in `docs/dev/SERVER_SECURITY.md`.
//!
//! The authorization code flow, with PKCE. The browser carries nothing but a code that works once. The server asks the
//! provider itself who that was, over a TLS connection that it checks.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use caravel_protocol::messages::sha256;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use time::OffsetDateTime;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

use crate::accounts::{self, hash, same};
use crate::db::Role;
use crate::settings::{Oidc, Settings};

/// Where the provider sends people back to.
pub const BACK: &str = "/sign-in/oidc/done";
/// How long the addresses of the provider are kept.
const KEPT: Duration = Duration::from_secs(3600);
/// The most that the provider may answer.
const MOST: u64 = 1024 * 1024;
/// Clocks differ.
const LEEWAY: i64 = 60;

/// The CAs that the system trusts, on Debian and on the RHEL family.
const SYSTEM: [&str; 2] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
];

/// What the provider says about itself.
#[derive(Deserialize, Clone, Debug)]
struct Endpoints {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Tokens {
    id_token: String,
}

/// Someone whom the provider knows.
#[derive(Debug, PartialEq)]
pub struct Person {
    /// What the provider calls them forever. A name can change, and go to someone else.
    pub subject: String,
    pub name: String,
    /// `None` if no group of theirs has a role.
    pub role: Option<Role>,
}

/// All that has to be remembered while somebody is with the provider, which only their browser has. The rest follows
/// from it, so strangers who begin and never come back take no memory.
pub struct Attempt(String);

impl Attempt {
    pub fn new() -> Result<Self> {
        accounts::secret().map(Self)
    }

    /// From the cookie.
    pub fn from(cookie: String) -> Self {
        Self(cookie)
    }

    pub fn cookie(&self) -> &str {
        &self.0
    }

    fn part(&self, what: &str) -> String {
        hash(&format!("{what} {}", self.0))
    }

    /// Whether the browser that comes back is the one that left.
    pub fn is_of(&self, state: &str) -> bool {
        same(&self.part("state"), state)
    }
}

pub struct Provider {
    settings: Oidc,
    back: String,
    agent: ureq::Agent,
    endpoints: Mutex<Option<(Instant, Endpoints)>>,
}

impl Provider {
    pub fn new(settings: &Settings, oidc: &Oidc) -> Result<Self> {
        let back = match &oidc.back {
            Some(back) => back.clone(),
            None => format!("{}{BACK}", settings.web_address()),
        };
        Ok(Self {
            agent: agent(oidc.ca.as_deref())?,
            settings: oidc.clone(),
            back,
            endpoints: Mutex::new(None),
        })
    }

    pub fn label(&self) -> &str {
        self.settings.label.as_deref().unwrap_or("OpenID Connect")
    }

    pub fn issuer(&self) -> &str {
        &self.settings.issuer
    }

    /// Ask where to send people, unless that is known. Not when the server starts, as it has to work without the provider.
    fn endpoints(&self) -> Result<Endpoints> {
        let kept = || {
            self.endpoints
                .lock()
                .map_err(|_| anyhow!("a thread failed"))
        };
        if let Some((when, endpoints)) = &*kept()?
            && when.elapsed() < KEPT
        {
            return Ok(endpoints.clone());
        }
        let base = self.issuer().trim_end_matches('/');
        let url = format!("{base}/.well-known/openid-configuration");
        let endpoints: Endpoints = read(self.agent.get(&url).call(), &url)?;
        check(&endpoints, self.issuer())?;
        *kept()? = Some((Instant::now(), endpoints.clone()));
        Ok(endpoints)
    }

    /// The address at the provider where someone signs in.
    pub fn ask(&self, attempt: &Attempt) -> Result<String> {
        let endpoints = self.endpoints()?;
        let challenge = URL_SAFE_NO_PAD.encode(sha256(attempt.part("verifier").as_bytes()));
        let mut scope = "openid profile email".to_string();
        for more in &self.settings.scopes {
            scope = format!("{scope} {more}");
        }
        let query = serde_urlencoded::to_string([
            ("response_type", "code"),
            ("client_id", &self.settings.client),
            ("redirect_uri", &self.back),
            ("scope", &scope),
            ("state", &attempt.part("state")),
            ("nonce", &attempt.part("nonce")),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ])?;
        let to = endpoints.authorization_endpoint;
        let join = if to.contains('?') { '&' } else { '?' };
        Ok(format!("{to}{join}{query}"))
    }

    /// Who came back with this code.
    pub fn who(&self, attempt: &Attempt, code: &str) -> Result<Person> {
        let endpoints = self.endpoints()?;
        let file = &self.settings.secret_file;
        let secret = fs::read_to_string(file);
        let secret = secret.with_context(|| format!("reading {}", file.display()))?;
        let (client, secret) = (self.settings.client.as_str(), secret.trim());
        let verifier = attempt.part("verifier");
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.back),
            ("code_verifier", &verifier),
        ];
        let url = &endpoints.token_endpoint;
        let mut request = self.agent.post(url).header("accept", "application/json");
        // The default is `client_secret_basic`, says the standard.
        let ways = endpoints.token_endpoint_auth_methods_supported.as_ref();
        if ways.is_none_or(|ways| ways.iter().any(|way| way == "client_secret_basic")) {
            let encoded =
                |text| serde_urlencoded::to_string([("", text)]).map(|t| t[1..].to_string());
            let both = STANDARD.encode(format!("{}:{}", encoded(client)?, encoded(secret)?));
            request = request.header("authorization", format!("Basic {both}"));
        } else {
            form.extend([("client_id", client), ("client_secret", secret)]);
        }
        let tokens: Tokens = read(request.send_form(form), url)?;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let claims = claims(&tokens.id_token)?;
        check_claims(&claims, self.issuer(), client, &attempt.part("nonce"), now)?;
        person(&claims, &self.settings)
    }
}

/// Only `https`, no redirects, and no proxy from the environment.
fn agent(ca: Option<&Path>) -> Result<ureq::Agent> {
    let ca = match ca {
        Some(ca) => ca,
        None => {
            let found = SYSTEM.iter().map(Path::new).find(|path| path.exists());
            found.context("this system has no list of CAs; install `ca-certificates`, or set `ca` in [web.oidc]")?
        }
    };
    let read = || -> Result<Vec<_>> {
        let all = CertificateDer::pem_file_iter(ca)?;
        let all = all.map(|one| Ok(Certificate::from_der(&one?).to_owned()));
        all.collect()
    };
    let roots = read().with_context(|| format!("reading {}", ca.display()))?;
    if roots.is_empty() {
        bail!("{} has no certificate", ca.display());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(RootCerts::new_with_certs(&roots));
    let config = ureq::Agent::config_builder()
        .tls_config(tls.build())
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)));
    Ok(config.build().new_agent())
}

/// What the provider answers is not shown in the error, as it can hold a token.
fn read<T: DeserializeOwned>(
    answer: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    url: &str,
) -> Result<T> {
    let mut answer = answer.with_context(|| format!("asking {url}"))?;
    let status = answer.status();
    let body = answer.body_mut().with_config().limit(MOST).read_to_vec();
    let body = body.with_context(|| format!("asking {url}"))?;
    if !status.is_success() {
        // Such as `invalid_client`. One word by the standard, so nothing else is taken over.
        let error = serde_json::from_slice::<Value>(&body).ok();
        let error = error.and_then(|e| Some(e["error"].as_str()?.to_string()));
        let word =
            |e: &String| e.len() < 50 && e.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        let error = error.filter(word).unwrap_or_default();
        bail!("{url} answered {status} {error}");
    }
    serde_json::from_slice(&body).map_err(|_| anyhow!("{url} did not answer as a provider does"))
}

fn check(endpoints: &Endpoints, issuer: &str) -> Result<()> {
    // Or a provider with several customers could answer for another one.
    if endpoints.issuer != issuer {
        bail!(
            "the provider calls itself {:?}, and `issuer` in [web.oidc] is {issuer:?}; they must be the same, also at the end",
            endpoints.issuer
        );
    }
    for url in [&endpoints.authorization_endpoint, &endpoints.token_endpoint] {
        if !url.starts_with("https://") || url.contains(|c: char| c.is_control() || c == '#') {
            bail!("the provider names an address that is not https: {url:?}");
        }
    }
    Ok(())
}

/// What is in an ID token. Its signature is not checked, and need not be: the token comes from the provider itself, over a
/// connection that shows who it is (OpenID Connect Core 1.0, 3.1.3.7, number 6). Never use this for one that came
/// any other way.
fn claims(token: &str) -> Result<Value> {
    let parts: Vec<&str> = token.split('.').collect();
    let [_, claims, _] = parts[..] else {
        bail!("the ID token of the provider is damaged");
    };
    let read = || serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).ok()?).ok();
    read().context("the ID token of the provider is damaged")
}

fn check_claims(claims: &Value, issuer: &str, client: &str, nonce: &str, now: i64) -> Result<()> {
    if claims["iss"] != issuer {
        bail!("the ID token is of another issuer");
    }
    let several = claims["aud"].as_array();
    let is_ours = match several {
        Some(all) => all.iter().any(|one| one == client),
        None => claims["aud"] == client,
    };
    // `azp` says for whom it was made, if that is not clear.
    let made_for = &claims["azp"];
    let is_unclear = several.is_some_and(|all| all.len() > 1) && made_for.is_null();
    if !is_ours || is_unclear || !made_for.is_null() && made_for != client {
        bail!("the ID token is for another program");
    }
    if !claims["nonce"]
        .as_str()
        .is_some_and(|sent| same(sent, nonce))
    {
        bail!("the ID token is not the answer to this sign-in");
    }
    // Some send a number with a fraction.
    let until = claims["exp"].as_f64().unwrap_or_default();
    if until <= (now - LEEWAY) as f64 {
        bail!("the ID token has expired; compare the clocks of both machines");
    }
    Ok(())
}

fn person(claims: &Value, settings: &Oidc) -> Result<Person> {
    let text = |claim: &str| claims[claim].as_str().filter(|text| !text.is_empty());
    let subject = text("sub").context("the ID token has no `sub`")?;
    if subject.len() > 255 {
        bail!("the `sub` in the ID token is too long");
    }
    let name = text("preferred_username").or_else(|| text("email"));
    let name = name.context("the ID token has neither `preferred_username` nor `email`")?;
    let name = accounts::name(name)?;
    let groups = match &claims[&settings.claim] {
        Value::String(one) => vec![one.as_str()],
        Value::Array(all) => all.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    let mut roles = groups
        .iter()
        .filter_map(|group| settings.groups.get(*group));
    let role = roles
        .clone()
        .find(|role| **role == Role::Admin)
        .or(roles.next());
    Ok(Person {
        subject: subject.into(),
        name,
        role: role.copied(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn settings() -> Oidc {
        toml::from_str(
            "issuer = 'https://id.example'\nclient = 'caravel'\nsecret_file = '/s'\n\
             [groups]\nops = 'admin'\nhelp = 'viewer'",
        )
        .unwrap()
    }

    #[test]
    fn an_id_token_must_be_for_this_sign_in() {
        let good =
            json!({"iss": "https://id.example", "aud": "caravel", "nonce": "n", "exp": 1000});
        let is_good = |claims: &Value, now| {
            check_claims(claims, "https://id.example", "caravel", "n", now).is_ok()
        };
        assert!(is_good(&good, 999) && is_good(&good, 1059) && !is_good(&good, 1060));
        let with = |claim: &str, value: Value| {
            let mut claims = good.clone();
            claims[claim] = value;
            is_good(&claims, 999)
        };
        assert!(with("aud", json!(["caravel"])) && with("azp", json!("caravel")));
        assert!(with("exp", json!(1000.5)));
        for (claim, value) in [
            ("iss", json!("https://id.example/")),
            ("iss", json!(null)),
            ("aud", json!("caravel2")),
            ("aud", json!([])),
            ("aud", json!(null)),
            ("aud", json!(["caravel", "other"])),
            ("azp", json!("other")),
            ("nonce", json!("m")),
            ("nonce", json!(null)),
            ("exp", json!(null)),
            ("exp", json!("9999")),
        ] {
            assert!(!with(claim, value.clone()), "{claim} {value}");
        }
    }

    #[test]
    fn groups_give_a_role() {
        let role = |groups: Value| {
            let claims = json!({"sub": "1", "preferred_username": "Ada", "groups": groups});
            person(&claims, &settings()).unwrap().role
        };
        assert_eq!(role(json!(["help", "ops"])), Some(Role::Admin));
        assert_eq!(role(json!("help")), Some(Role::Viewer));
        for none in [
            json!([]),
            json!(["Ops", "ops ", 1]),
            json!(null),
            json!({"ops": 1}),
        ] {
            assert_eq!(role(none.clone()), None, "{none}");
        }
        for wrong in [
            json!({"preferred_username": "ada"}),
            json!({"sub": "", "preferred_username": "ada"}),
            json!({"sub": "1"}),
            json!({"sub": "1", "email": "<b>@x"}),
            json!({"sub": "x".repeat(256), "email": "a@x"}),
        ] {
            assert!(person(&wrong, &settings()).is_err(), "{wrong}");
        }
        let mail = person(&json!({"sub": "1", "email": "Ada@x.org"}), &settings());
        assert_eq!(mail.unwrap().name, "ada@x.org");
    }

    #[test]
    fn the_provider_must_be_who_it_should_be() {
        let of = |issuer: &str, to: &str| Endpoints {
            issuer: issuer.into(),
            authorization_endpoint: to.into(),
            token_endpoint: "https://id.example/token".into(),
            token_endpoint_auth_methods_supported: None,
        };
        let issuer = "https://id.example";
        assert!(check(&of(issuer, "https://id.example/a"), issuer).is_ok());
        assert!(check(&of("https://id.example/", "https://id.example/a"), issuer).is_err());
        for bad in [
            "http://id.example/a",
            "javascript:x",
            "https://a/\nx",
            "https://a/#x",
        ] {
            assert!(check(&of(issuer, bad), issuer).is_err(), "{bad}");
        }
    }

    #[test]
    fn each_part_of_an_attempt_is_another() {
        let attempt = Attempt::from("a".repeat(64));
        assert!(attempt.is_of(&attempt.part("state")));
        assert!(!attempt.is_of(&attempt.part("nonce")) && !attempt.is_of(attempt.cookie()));
        // Between 43 and 128 characters, says PKCE.
        assert_eq!(attempt.part("verifier").len(), 64);
        assert!(claims("a.b").is_err() && claims("a.%.c").is_err() && claims("a.e30.c").is_ok());
    }
}
