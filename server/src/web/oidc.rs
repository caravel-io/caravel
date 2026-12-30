//! Signing in through a provider that speaks OpenID Connect, such as Microsoft Entra ID or Okta. What it has to hold out
//! against is in `docs/dev/SERVER_SECURITY.md`.
//!
//! The authorization code flow, with PKCE. The browser carries nothing but a code that works once. The server asks the
//! provider itself who that was, over a TLS connection that it checks. It asks again while the session lasts, with a refresh token
//! that is only ever in memory.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use caravel_protocol::messages::sha256;
use caravel_protocol::output::plain;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use time::OffsetDateTime;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

use crate::accounts::{self, hash, same};
use crate::db::Role;
use crate::limits::lock;
use crate::settings::{Oidc, Settings};

/// Where the provider sends people back to.
pub const BACK: &str = "/sign-in/oidc/done";
/// How long the addresses of the provider are kept.
const KEPT: Duration = Duration::from_secs(3600);
/// The most that the provider may answer.
const MOST: u64 = 1024 * 1024;
/// Clocks differ.
const LEEWAY: i64 = 60;
/// The most time between two questions about somebody who is signed in, and how long their session goes on after that if the
/// provider does not answer. The least time is a twelfth of it.
const HOUR: Duration = Duration::from_secs(3600);
/// With these, the provider says no to the person. Anything else that goes wrong can also be a mistake in the settings or a problem
/// of the provider.
const REFUSALS: [&str; 7] = [
    "access_denied",
    "account_selection_required",
    "consent_required",
    "interaction_required",
    "invalid_grant",
    "login_required",
    "unauthorized_client",
];

/// The CAs that the system trusts, on Debian and on the RHEL family.
const SYSTEM: [&str; 2] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
];

/// What our own tests change, as they can neither wait for an hour nor ask Microsoft. A release is built without this.
#[cfg(debug_assertions)]
fn for_tests(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(not(debug_assertions))]
fn for_tests(_name: &str) -> Option<String> {
    None
}

/// Why there is no answer about somebody.
#[derive(Debug)]
pub enum Trouble {
    /// The provider said no, or something that must not be believed.
    No(anyhow::Error),
    /// It could not be asked, or has a problem.
    Silent(anyhow::Error),
}

impl Trouble {
    pub fn why(&self) -> &anyhow::Error {
        match self {
            Self::No(why) | Self::Silent(why) => why,
        }
    }
}

/// What nobody thought of counts as a no.
impl From<anyhow::Error> for Trouble {
    fn from(why: anyhow::Error) -> Self {
        Self::No(why)
    }
}

/// What the provider says about itself.
#[derive(Deserialize, Clone, Debug)]
struct Endpoints {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    userinfo_endpoint: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
    #[serde(default)]
    scopes_supported: Vec<String>,
    /// Only Entra ID has it.
    msgraph_host: Option<String>,
}

/// All of them are secrets, so this cannot be printed.
#[derive(Deserialize)]
struct Tokens {
    id_token: Option<String>,
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<Value>,
    /// What was granted. Not there if that is all that was asked for.
    scope: Option<String>,
}

impl Tokens {
    /// How long the access token works. Some send the number as text.
    fn lasts(&self) -> Option<Duration> {
        let time = self.expires_in.as_ref()?;
        let seconds = time.as_u64().or_else(|| time.as_str()?.parse().ok())?;
        Some(Duration::from_secs(seconds))
    }
}

/// Someone whom the provider knows.
#[derive(Debug, PartialEq)]
pub struct Person {
    /// What the provider calls them forever. A name can change, and go to someone else.
    pub subject: String,
    pub name: String,
    /// `None` if nothing that the provider says gives them one.
    pub role: Option<Role>,
    /// What the provider sent, for an admin who wonders why somebody has no role.
    pub said: String,
}

/// What it takes to ask about somebody again. It holds a secret, so it cannot be printed, and it is never stored.
pub struct Grant {
    subject: String,
    refresh: Option<String>,
    /// What to ask for again, or nothing if the provider knows.
    scope: Option<String>,
    /// When to ask again. Without a refresh token, the session ends then.
    due: Instant,
    /// When the session ends if the provider goes on not answering.
    last: Option<Instant>,
}

impl Grant {
    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn is_due(&self) -> bool {
        self.due <= Instant::now()
    }

    pub fn ask_at_once(&mut self) {
        self.due = Instant::now();
    }

    /// Until the session ends because nobody can be asked again.
    pub fn left(&self) -> Option<Duration> {
        let until = self.due.saturating_duration_since(Instant::now());
        self.refresh.is_none().then_some(until)
    }
}

/// What came of asking again.
pub enum Again {
    /// With the role that they have now.
    Role(Option<Role>),
    /// Their session goes on for now, as the provider did not answer.
    Later(anyhow::Error),
    /// Their session is over, as nobody can be asked any more.
    End(anyhow::Error),
    /// Their session is over, as the provider said no.
    Refused(anyhow::Error),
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
    hour: Duration,
    /// Where the groups are if the ID token has no room for them, in place of Microsoft.
    graph: Option<String>,
}

impl Provider {
    pub fn new(settings: &Settings, oidc: &Oidc) -> Result<Self> {
        let back = match &oidc.back {
            Some(back) => back.clone(),
            None => format!("{}{BACK}", settings.web_address()),
        };
        let hour = for_tests("CARAVEL_TEST_HOUR").and_then(|seconds| seconds.parse().ok());
        Ok(Self {
            agent: agent(oidc.ca.as_deref())?,
            settings: oidc.clone(),
            back,
            endpoints: Mutex::new(None),
            hour: hour.map_or(HOUR, Duration::from_secs),
            graph: for_tests("CARAVEL_TEST_GRAPH"),
        })
    }

    pub fn name(&self) -> &str {
        &self.settings.name
    }

    pub fn issuer(&self) -> &str {
        &self.settings.issuer
    }

    /// Ask where to send people, unless that is known. Not when the server starts, as it has to work without the provider.
    fn endpoints(&self) -> Result<Endpoints, Trouble> {
        if let Some((when, endpoints)) = &*lock(&self.endpoints)
            && when.elapsed() < KEPT
        {
            return Ok(endpoints.clone());
        }
        let base = self.issuer().trim_end_matches('/');
        let url = format!("{base}/.well-known/openid-configuration");
        let endpoints: Endpoints = read(self.agent.get(&url).call(), &url)?;
        check(&endpoints, self.issuer())?;
        *lock(&self.endpoints) = Some((Instant::now(), endpoints.clone()));
        Ok(endpoints)
    }

    /// With the scope for refresh tokens, if the provider has it.
    fn scope(&self, endpoints: &Endpoints) -> String {
        let mut scopes = self.settings.scopes.clone();
        let more = "offline_access".to_string();
        if endpoints.scopes_supported.contains(&more) && !scopes.contains(&more) {
            scopes.push(more);
        }
        scopes.join(" ")
    }

    /// The address at the provider where someone signs in.
    pub fn ask(&self, attempt: &Attempt) -> Result<String, Trouble> {
        let endpoints = self.endpoints()?;
        let challenge = URL_SAFE_NO_PAD.encode(sha256(attempt.part("verifier").as_bytes()));
        let (scope, state, nonce) = (
            self.scope(&endpoints),
            attempt.part("state"),
            attempt.part("nonce"),
        );
        let mut query = vec![
            ("response_type", "code"),
            ("client_id", &self.settings.client_id),
            ("redirect_uri", &self.back),
            ("scope", &scope),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];
        query.extend(self.settings.login_prompt.map(|p| ("prompt", p.word())));
        let query = serde_urlencoded::to_string(query).context("writing an address")?;
        let to = endpoints.authorization_endpoint;
        let join = if to.contains('?') { '&' } else { '?' };
        Ok(format!("{to}{join}{query}"))
    }

    /// Who came back with this code, and what it takes to ask about them again.
    pub fn who(&self, attempt: &Attempt, code: &str) -> Result<(Person, Grant), Trouble> {
        let endpoints = self.endpoints()?;
        let verifier = attempt.part("verifier");
        let form = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.back),
            ("code_verifier", &verifier),
        ];
        let tokens = self.tokens(&endpoints, &form)?;
        let id = tokens.id_token.as_deref();
        let id = claims(id.context("the provider sent no ID token")?)?;
        check_claims(&id, self.issuer(), &self.settings.client_id)?;
        check_nonce(&id, &attempt.part("nonce"))?;
        let subject = subject(&id)?;
        let sources = self.sources(&endpoints, id, &tokens, true)?;
        let person = Person {
            name: self.login(&sources)?,
            role: self.role(&endpoints, &sources, &tokens)?,
            subject: subject.clone(),
            said: self.said(&sources),
        };
        // By the standard, this may not be more than what was granted. Entra ID only names what its access token is for, and wants
        // all that was asked for.
        let scope = match self.graph(&endpoints) {
            Some(_) => Some(self.scope(&endpoints)),
            None => tokens.scope.clone(),
        };
        let grant = Grant {
            due: self.due(&tokens),
            subject,
            scope,
            refresh: tokens.refresh_token,
            last: None,
        };
        Ok((person, grant))
    }

    fn due(&self, tokens: &Tokens) -> Instant {
        let lasts = tokens.lasts().unwrap_or(self.hour);
        let wait = match tokens.refresh_token {
            Some(_) => lasts.clamp(self.hour / 12, self.hour),
            // Or people would have to sign in again every few minutes. At most a day, so that no sum can overflow: a session has its
            // own end.
            None => lasts.clamp(self.hour, 24 * HOUR),
        };
        Instant::now() + wait
    }

    /// Ask about somebody who is signed in. Only one at a time may do so for a grant, as a refresh token can work only once.
    pub fn ask_again(&self, grant: &mut Grant) -> Again {
        match self.refresh(grant) {
            Ok(role) => {
                grant.last = None;
                Again::Role(role)
            }
            Err(Trouble::No(why)) if grant.refresh.is_none() => Again::End(why),
            Err(Trouble::No(why)) => Again::Refused(why),
            Err(Trouble::Silent(why)) => {
                let last = *grant.last.get_or_insert(grant.due + self.hour);
                let now = Instant::now();
                if now >= last {
                    return Again::End(why.context("the provider has not answered for too long"));
                }
                grant.due = last.min(now + self.hour / 12);
                Again::Later(why)
            }
        }
    }

    fn refresh(&self, grant: &mut Grant) -> Result<Option<Role>, Trouble> {
        let old = grant.refresh.clone();
        let old = old.context("the provider gave no refresh token, so it cannot be asked again")?;
        let endpoints = self.endpoints()?;
        let mut form = vec![("grant_type", "refresh_token"), ("refresh_token", &old)];
        form.extend(grant.scope.as_deref().map(|scope| ("scope", scope)));
        let mut tokens = self.tokens(&endpoints, &form)?;
        // At once, whatever comes next: the old one may not work any more.
        let new = tokens.refresh_token.take().unwrap_or(old);
        grant.refresh = Some(new.clone());
        tokens.refresh_token = Some(new);
        let id = match &tokens.id_token {
            Some(id) => {
                let id = claims(id)?;
                check_claims(&id, self.issuer(), &self.settings.client_id)?;
                if subject(&id)? != grant.subject {
                    return Err(anyhow!("the new ID token is about somebody else").into());
                }
                id
            }
            // The standard allows this. Then all has to come from the userinfo endpoint.
            None if endpoints.userinfo_endpoint.is_some() => json!({"sub": grant.subject}),
            None => return Err(anyhow!("the provider sent no new ID token").into()),
        };
        let sources = self.sources(&endpoints, id, &tokens, false)?;
        let role = self.role(&endpoints, &sources, &tokens)?;
        grant.due = self.due(&tokens);
        Ok(role)
    }

    /// Ask the token endpoint, with the secret of this server.
    fn tokens(&self, endpoints: &Endpoints, form: &[(&str, &str)]) -> Result<Tokens, Trouble> {
        let mut form = form.to_vec();
        let file = &self.settings.client_secret_file;
        let secret = fs::read_to_string(file);
        let secret = secret.with_context(|| format!("reading {}", file.display()));
        let secret = secret.map_err(Trouble::Silent)?;
        let (client, secret) = (self.settings.client_id.as_str(), secret.trim());
        let url = &endpoints.token_endpoint;
        let mut request = self.agent.post(url).header("accept", "application/json");
        // The default is `client_secret_basic`, says the standard.
        let ways = endpoints.token_endpoint_auth_methods_supported.as_ref();
        if ways.is_none_or(|ways| ways.iter().any(|way| way == "client_secret_basic")) {
            let encoded = |text| {
                let pair = serde_urlencoded::to_string([("", text)]);
                pair.map(|t| t[1..].to_string())
                    .context("writing the secret")
            };
            let both = STANDARD.encode(format!("{}:{}", encoded(client)?, encoded(secret)?));
            request = request.header("authorization", format!("Basic {both}"));
        } else {
            form.extend([("client_id", client), ("client_secret", secret)]);
        }
        read(request.send_form(form), url)
    }

    /// Everything that the provider says about someone: the ID token, and what the userinfo endpoint says if something is missing.
    fn sources(
        &self,
        endpoints: &Endpoints,
        id: Value,
        tokens: &Tokens,
        with_login: bool,
    ) -> Result<Vec<Value>, Trouble> {
        let subject = subject(&id)?;
        let mut sources = vec![id];
        let has = |claim: &str| find(&sources, claim).is_some();
        let settings = &self.settings;
        let is_enough = (!with_login || self.login_of(&sources).is_some())
            && (self.roles(&sources).max() == Some(Role::Admin)
                || settings.roles_claim.as_deref().is_none_or(has)
                    && (settings.groups.is_empty()
                        || has(&settings.groups_claim)
                        || is_overage(&sources))
                    && (settings.users.is_empty() || has("email") && has("email_verified")));
        if !is_enough
            && let (Some(url), Some(access)) = (&endpoints.userinfo_endpoint, &tokens.access_token)
        {
            let request = self.agent.get(url).header("accept", "application/json");
            let bearer = format!("Bearer {access}");
            let more: Value = read(request.header("authorization", bearer).call(), url)?;
            // Or somebody could be given what belongs to another (OpenID Connect Core 1.0, 5.3.2).
            if more["sub"].as_str() != Some(&subject) {
                return Err(anyhow!("the userinfo endpoint answered about somebody else").into());
            }
            sources.push(more);
        }
        Ok(sources)
    }

    fn login_of<'a>(&self, sources: &'a [Value]) -> Option<&'a str> {
        let text = |claim: &str| find(sources, claim)?.as_str().filter(|t| !t.is_empty());
        match &self.settings.login_claim {
            Some(claim) => text(claim),
            None => text("preferred_username").or_else(|| text("email")),
        }
    }

    fn login(&self, sources: &[Value]) -> Result<String> {
        let claim = self.settings.login_claim.as_deref();
        let claim = claim.unwrap_or("preferred_username` or `email");
        let login = self.login_of(sources);
        let login = login.with_context(|| format!("the provider sent no `{claim}`"))?;
        accounts::name(login).with_context(|| {
            let login = plain(login, 100);
            format!("{login:?}, from `{claim}`, cannot be a name here; see `login_claim`")
        })
    }

    /// The names of all claims, and what is in those that give roles.
    fn said(&self, sources: &[Value]) -> String {
        let names = sources.iter().filter_map(Value::as_object);
        let names: BTreeSet<&str> = names.flat_map(|o| o.keys()).map(String::as_str).collect();
        let names: Vec<&str> = names.into_iter().collect();
        let mut said = format!("the provider sent the claims {}", names.join(", "));
        let settings = &self.settings;
        let groups = (!settings.groups.is_empty()).then_some(&settings.groups_claim);
        for claim in settings.roles_claim.iter().chain(groups) {
            match find(sources, claim) {
                Some(value) => said += &format!("; `{claim}` is {value}"),
                None => said += &format!("; there is no `{claim}`"),
            }
        }
        plain(&said, 1000)
    }

    /// Every role that the claims give.
    fn roles(&self, sources: &[Value]) -> impl Iterator<Item = Role> {
        let settings = &self.settings;
        let claim = settings.roles_claim.as_deref();
        let said = claim.and_then(|claim| find(sources, claim));
        let said = texts(said).into_iter().filter_map(|role| match role {
            "admin" => Some(Role::Admin),
            "viewer" => Some(Role::Viewer),
            _ => None,
        });
        let groups = texts(find(sources, &settings.groups_claim));
        let groups = groups.into_iter().filter_map(|g| settings.groups.get(g));
        // Both claims from the same place, as one belongs to the other.
        let pair = sources
            .iter()
            .find(|source| claim_of(source, "email_verified").is_some());
        let user = pair.and_then(|source| {
            let verified = &source["email_verified"];
            let is_verified = *verified == true || verified == "true";
            let address = source["email"].as_str().filter(|_| is_verified)?;
            settings.users.get(&address.to_ascii_lowercase())
        });
        let all: Vec<Role> = said.chain(groups.chain(user).copied()).collect();
        all.into_iter()
    }

    /// What somebody may do. If Entra ID left out their groups, Microsoft Graph has them.
    fn role(
        &self,
        endpoints: &Endpoints,
        sources: &[Value],
        tokens: &Tokens,
    ) -> Result<Option<Role>, Trouble> {
        let role = self.roles(sources).max();
        let groups = &self.settings.groups;
        if role == Some(Role::Admin) || groups.is_empty() || !is_overage(sources) {
            return Ok(role);
        }
        let graph = self.graph(endpoints);
        let graph =
            graph.context("the provider left out the groups, as this person is in too many")?;
        let access = tokens.access_token.as_deref();
        let access = access.context("the provider sent no access token")?;
        let ids = self.groups_at(&graph, access)?;
        let more = ids.iter().filter_map(|id| groups.get(id)).copied();
        Ok(role.into_iter().chain(more).max())
    }

    /// Microsoft Graph in the cloud of the issuer. The addresses are ours, and never from a token.
    fn graph(&self, endpoints: &Endpoints) -> Option<String> {
        if self.graph.is_some() {
            return self.graph.clone();
        }
        let host = self.issuer().strip_prefix("https://")?.split('/').next()?;
        let graph = match host {
            "login.microsoftonline.com" => "graph.microsoft.com",
            // Two clouds have the same address to sign in.
            "login.microsoftonline.us" => match endpoints.msgraph_host.as_deref() {
                Some("dod-graph.microsoft.us") => "dod-graph.microsoft.us",
                _ => "graph.microsoft.us",
            },
            "login.partner.microsoftonline.cn" | "login.chinacloudapi.cn" => {
                "microsoftgraph.chinacloudapi.cn"
            }
            _ => return None,
        };
        Some(format!("https://{graph}"))
    }

    /// The IDs of all groups that somebody is in, also through other groups.
    fn groups_at(&self, graph: &str, access: &str) -> Result<Vec<String>, Trouble> {
        #[derive(Deserialize)]
        struct Page {
            value: Vec<String>,
            #[serde(rename = "@odata.nextLink")]
            next: Option<String>,
        }
        let url = format!("{graph}/v1.0/me/getMemberObjects");
        let request = self.agent.post(&url).header("accept", "application/json");
        let request = request
            .header("authorization", format!("Bearer {access}"))
            .content_type("application/json");
        let answer = request.send(r#"{"securityEnabledOnly": false}"#);
        let why = "this person is in too many groups for the ID token, and Microsoft Graph did not say which. The app needs the \
                   delegated permission `User.Read`, and `scopes` in [web.oidc] has to list \"User.Read\"";
        let page: Page = read(answer, &url).map_err(|trouble| match trouble {
            Trouble::No(e) => Trouble::No(e.context(why)),
            Trouble::Silent(e) => Trouble::Silent(e.context(why)),
        })?;
        // Never with only some of them, and without a word.
        if page.next.is_some() {
            return Err(anyhow!("Microsoft Graph did not send all groups at once").into());
        }
        Ok(page.value)
    }
}

/// A claim by its name, which can have dots in it, or else by its path.
fn claim_of<'a>(claims: &'a Value, name: &str) -> Option<&'a Value> {
    let by_path = || {
        name.split('.')
            .try_fold(claims, |claims, part| claims.get(part))
    };
    let found = claims.get(name).or_else(by_path);
    found.filter(|value| !value.is_null())
}

/// From the first source that has it.
fn find<'a>(sources: &'a [Value], name: &str) -> Option<&'a Value> {
    sources.iter().find_map(|claims| claim_of(claims, name))
}

/// The texts in a claim that is a text or a list.
fn texts(claim: Option<&Value>) -> Vec<&str> {
    match claim {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(all)) => all.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    }
}

/// Whether Entra ID left out the groups, as there are too many.
fn is_overage(sources: &[Value]) -> bool {
    let id = &sources[0];
    let says = &id["hasgroups"];
    id["groups"].is_null()
        && (!id["_claim_names"]["groups"].is_null() || *says == true || says == "true")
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
) -> Result<T, Trouble> {
    let silent = |e: ureq::Error| Trouble::Silent(anyhow!(e).context(format!("asking {url}")));
    let mut answer = answer.map_err(silent)?;
    let status = answer.status();
    let body = answer.body_mut().with_config().limit(MOST).read_to_vec();
    let body = body.map_err(silent)?;
    if !status.is_success() {
        // Such as `invalid_client`. One word by the standard, so nothing else is taken over.
        let error = serde_json::from_slice::<Value>(&body).ok();
        let error = error.and_then(|e| Some(e["error"].as_str()?.to_string()));
        let word =
            |e: &String| e.len() < 50 && e.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        let error = error.filter(word).unwrap_or_default();
        let why = anyhow!("{url} answered {status} {error}");
        return Err(match REFUSALS.contains(&error.as_str()) {
            true => Trouble::No(why),
            false => Trouble::Silent(why),
        });
    }
    let strange = |_| Trouble::Silent(anyhow!("{url} did not answer as a provider does"));
    serde_json::from_slice(&body).map_err(strange)
}

fn check(endpoints: &Endpoints, issuer: &str) -> Result<()> {
    // Or a provider with several customers could answer for another one.
    if endpoints.issuer != issuer {
        bail!(
            "the provider calls itself {:?}, and `issuer` in [web.oidc] is {issuer:?}; they must be the same, also at the end",
            endpoints.issuer
        );
    }
    let all = [&endpoints.authorization_endpoint, &endpoints.token_endpoint];
    for url in all.into_iter().chain(&endpoints.userinfo_endpoint) {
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

/// Whether an ID token is from this provider, for this server, and still counts.
fn check_claims(claims: &Value, issuer: &str, client: &str) -> Result<()> {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    check_claims_at(claims, issuer, client, now)
}

fn check_claims_at(claims: &Value, issuer: &str, client: &str, now: i64) -> Result<()> {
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
    // Some send a number with a fraction.
    let until = claims["exp"].as_f64().unwrap_or_default();
    if until <= (now - LEEWAY) as f64 {
        bail!("the ID token has expired; compare the clocks of both machines");
    }
    Ok(())
}

fn check_nonce(claims: &Value, nonce: &str) -> Result<()> {
    let sent = claims["nonce"].as_str();
    if !sent.is_some_and(|sent| same(sent, nonce)) {
        bail!("the ID token is not the answer to this sign-in");
    }
    Ok(())
}

fn subject(claims: &Value) -> Result<String> {
    let subject = claims["sub"].as_str().filter(|text| !text.is_empty());
    let subject = subject.context("the ID token has no `sub`")?;
    if subject.len() > 255 {
        bail!("the `sub` in the ID token is too long");
    }
    Ok(subject.into())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const GOOD: &str =
        "issuer = 'https://id.example'\nclient_id = 'caravel'\nclient_secret_file = '/s'\n";

    /// One that is never asked anything.
    fn provider(more: &str) -> Provider {
        let settings = Settings::parse("names = ['a']").unwrap();
        let oidc: Oidc = toml::from_str(&format!("{GOOD}{more}")).unwrap();
        Provider {
            settings: oidc,
            back: settings.web_address(),
            agent: ureq::Agent::new_with_defaults(),
            endpoints: Mutex::new(None),
            hour: HOUR,
            graph: None,
        }
    }

    fn endpoints(issuer: &str, to: &str) -> Endpoints {
        Endpoints {
            issuer: issuer.into(),
            authorization_endpoint: to.into(),
            token_endpoint: "https://id.example/token".into(),
            userinfo_endpoint: None,
            token_endpoint_auth_methods_supported: None,
            scopes_supported: vec![],
            msgraph_host: None,
        }
    }

    #[test]
    fn an_id_token_must_be_for_this_server() {
        let good = json!({"iss": "https://id.example", "aud": "caravel", "exp": 1000});
        let is_good = |claims: &Value, now| {
            check_claims_at(claims, "https://id.example", "caravel", now).is_ok()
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
            ("exp", json!(null)),
            ("exp", json!("9999")),
        ] {
            assert!(!with(claim, value.clone()), "{claim} {value}");
        }
        assert!(check_nonce(&json!({"nonce": "n"}), "n").is_ok());
        for nonce in [json!("m"), json!(null), json!("")] {
            assert!(check_nonce(&json!({"nonce": nonce}), "n").is_err());
        }
        for wrong in [
            json!({}),
            json!({"sub": ""}),
            json!({"sub": 1}),
            json!({"sub": "x".repeat(256)}),
        ] {
            assert!(subject(&wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_claim_is_found_by_its_name_and_then_by_its_path() {
        let claims =
            json!({"a.b": 1, "a": {"b": 2, "c": {"d": 3}, "n": null}, "https://x.org/roles": 4});
        let find = |name| claim_of(&claims, name).and_then(Value::as_i64);
        assert_eq!(find("a.b"), Some(1));
        assert_eq!(find("a.c.d"), Some(3));
        assert_eq!(find("https://x.org/roles"), Some(4));
        for none in [
            "",
            ".",
            "a.",
            "a.c.d.e",
            "a.n",
            "b",
            "A.b",
            "a.c.",
            "https://x.org",
        ] {
            assert_eq!(find(none), None, "{none:?}");
        }
    }

    #[test]
    fn groups_give_a_role() {
        let provider = provider("[groups]\nops = 'admin'\nhelp = 'viewer'");
        let role = |groups: Value| {
            provider
                .roles(&[json!({"groups": groups, "roles": ["admin"]})])
                .max()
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
    }

    #[test]
    fn roles_must_be_exactly_right_and_in_the_claim_that_was_named() {
        let role = |claim: &str, claims: Value| {
            let provider = provider(&format!("roles_claim = '{claim}'"));
            provider.roles(&[claims]).max()
        };
        assert_eq!(
            role("roles", json!({"roles": ["viewer", "admin", "x"]})),
            Some(Role::Admin)
        );
        assert_eq!(
            role("roles", json!({"roles": "viewer"})),
            Some(Role::Viewer)
        );
        assert_eq!(
            role("a.roles", json!({"a": {"roles": ["admin"]}})),
            Some(Role::Admin)
        );
        for none in [
            json!([
                "Admin",
                "ADMIN",
                "admin ",
                " admin",
                "admins",
                "administrator",
                "caravel-admin",
                ""
            ]),
            json!("admin viewer"),
            json!("admin,viewer"),
            json!([["admin"]]),
            json!({"admin": true}),
            json!(true),
            json!(null),
        ] {
            assert_eq!(role("roles", json!({"roles": none})), None, "{none}");
        }
        assert_eq!(role("a.roles", json!({"roles": ["admin"]})), None);
    }

    #[test]
    fn a_mail_address_counts_only_if_it_is_verified() {
        let provider =
            provider("[users]\n'anne@example.org' = 'admin'\n'kay@example.org' = 'viewer'");
        let role = |claims: &[Value]| provider.roles(claims).max();
        let of =
            |address: &str, verified: Value| json!({"email": address, "email_verified": verified});
        assert_eq!(
            role(&[of("Anne@Example.ORG", json!(true))]),
            Some(Role::Admin)
        );
        assert_eq!(
            role(&[of("anne@example.org", json!("true"))]),
            Some(Role::Admin)
        );
        for no in [
            json!(false),
            json!("false"),
            json!(null),
            json!(1),
            json!("True"),
            json!([true]),
        ] {
            assert_eq!(role(&[of("anne@example.org", no.clone())]), None, "{no}");
        }
        // The first letter is the sign for kelvin, which becomes a `k` in lower case.
        assert_eq!(role(&[of("\u{212a}ay@example.org", json!(true))]), None);
        assert_eq!(role(&[of("anne@example.org ", json!(true))]), None);
        // One place says who, and another that some address is verified.
        let apart = [
            json!({"email": "anne@example.org"}),
            of("eve@example.org", json!(true)),
        ];
        assert_eq!(role(&apart), None);
        let both = [
            json!({"email": "anne@example.org"}),
            of("anne@example.org", json!(true)),
        ];
        assert_eq!(role(&both), Some(Role::Admin));
    }

    #[test]
    fn the_name_here_is_from_the_claim_that_was_named() {
        let usual = provider("");
        let login = |provider: &Provider, claims: Value| {
            provider.login(&[claims]).map_err(|e| format!("{e:#}"))
        };
        assert_eq!(
            login(
                &usual,
                json!({"preferred_username": "Anne", "email": "x@y"})
            )
            .unwrap(),
            "anne"
        );
        assert_eq!(
            login(&usual, json!({"email": "Anne@x.org"})).unwrap(),
            "anne@x.org"
        );
        assert!(
            login(&usual, json!({}))
                .unwrap_err()
                .contains("sent no `preferred_username` or `email`")
        );
        let wrong = login(&usual, json!({"email": "<b>@x"})).unwrap_err();
        assert!(
            wrong.contains("cannot be a name here; see `login_claim`"),
            "{wrong}"
        );
        let own = provider("login_claim = 'nickname'");
        assert_eq!(
            login(&own, json!({"email": "a@b", "nickname": "anne"})).unwrap(),
            "anne"
        );
        assert!(
            login(&own, json!({"email": "a@b"}))
                .unwrap_err()
                .contains("sent no `nickname`")
        );
    }

    #[test]
    fn microsoft_graph_is_only_asked_where_we_know_it() {
        let graph = |issuer: &str, says: Option<&str>| {
            let mut provider = provider("");
            provider.settings.issuer = issuer.into();
            let mut endpoints = endpoints(issuer, "https://id.example/a");
            endpoints.msgraph_host = says.map(String::from);
            provider.graph(&endpoints)
        };
        let is = |host: &str| Some(format!("https://{host}"));
        assert_eq!(
            graph(
                "https://login.microsoftonline.com/1/v2.0",
                Some("evil.example")
            ),
            is("graph.microsoft.com")
        );
        assert_eq!(
            graph(
                "https://login.microsoftonline.us/1/v2.0",
                Some("evil.example")
            ),
            is("graph.microsoft.us")
        );
        assert_eq!(
            graph(
                "https://login.microsoftonline.us/1/v2.0",
                Some("dod-graph.microsoft.us")
            ),
            is("dod-graph.microsoft.us")
        );
        assert_eq!(
            graph("https://login.partner.microsoftonline.cn/1/v2.0", None),
            is("microsoftgraph.chinacloudapi.cn")
        );
        for other in [
            "https://id.example",
            "https://login.microsoftonline.com.evil.example/1",
            "https://login.microsoftonline.com@evil.example/1",
            "https://evil.example/login.microsoftonline.com",
        ] {
            assert_eq!(graph(other, Some("graph.microsoft.com")), None, "{other}");
        }
        assert!(is_overage(&[json!({"_claim_names": {"groups": "src1"}})]));
        assert!(
            is_overage(&[json!({"hasgroups": true})])
                && is_overage(&[json!({"hasgroups": "true"})])
        );
        for not in [
            json!({}),
            json!({"_claim_names": {"x": "y"}}),
            json!({"groups": [], "hasgroups": true}),
        ] {
            assert!(!is_overage(std::slice::from_ref(&not)), "{not}");
        }
    }

    #[test]
    fn the_time_until_the_next_question() {
        let provider = provider("");
        let wait = |refresh: Option<&str>, lasts: Value| {
            let tokens = Tokens {
                id_token: None,
                access_token: None,
                refresh_token: refresh.map(String::from),
                expires_in: Some(lasts),
                scope: None,
            };
            let wait = provider.due(&tokens) - Instant::now();
            (wait.as_secs() + 1) / 60
        };
        let with = |lasts| wait(Some("r"), lasts);
        assert_eq!(
            (with(json!(1)), with(json!(1800)), with(json!("1800"))),
            (5, 30, 30)
        );
        assert_eq!(
            (
                with(json!(90_000)),
                with(json!(null)),
                with(json!(u64::MAX))
            ),
            (60, 60, 60)
        );
        let without = |lasts| wait(None, lasts);
        assert_eq!((without(json!(300)), without(json!(7200))), (60, 120));
        assert_eq!(without(json!(u64::MAX)), 24 * 60);
    }

    #[test]
    fn the_provider_must_be_who_it_should_be() {
        let issuer = "https://id.example";
        assert!(check(&endpoints(issuer, "https://id.example/a"), issuer).is_ok());
        assert!(
            check(
                &endpoints("https://id.example/", "https://id.example/a"),
                issuer
            )
            .is_err()
        );
        for bad in [
            "http://id.example/a",
            "javascript:x",
            "https://a/\nx",
            "https://a/#x",
        ] {
            assert!(check(&endpoints(issuer, bad), issuer).is_err(), "{bad}");
            let mut other = endpoints(issuer, "https://id.example/a");
            other.userinfo_endpoint = Some(bad.into());
            assert!(check(&other, issuer).is_err(), "{bad}");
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
