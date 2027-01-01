//! Signing in through a provider, which is made here, and does what a test tells it to.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rustls::pki_types::PrivateKeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use super::*;

#[path = "oidc_commands.rs"]
mod commands;

const SECRET: &str = "s3cret & more";

/// What the provider does next.
#[derive(Clone)]
struct Play {
    /// Laid over the claims of the ID token.
    claims: Value,
    /// What the userinfo endpoint says. Without it, there is none.
    userinfo: Option<Value>,
    /// The status and answer of what stands in for Microsoft Graph.
    graph: (u16, Value),
    issuer: Option<String>,
    is_down: bool,
    /// Whether it gives refresh tokens. Each works once.
    refreshes: bool,
    expires_in: u64,
    /// The error that a refresh gets.
    refuses: Option<&'static str>,
    /// Whether a refresh gets an ID token.
    renews_id: bool,
}

type Asked = (HashMap<String, String>, String);

struct Provider {
    issuer: String,
    play: Arc<Mutex<Play>>,
    /// The forms that came to the token endpoint, with the header `authorization`.
    asked: Arc<Mutex<Vec<Asked>>>,
    /// The nonce that belongs to each code, and the challenge.
    codes: Arc<Mutex<HashMap<String, (String, String)>>>,
    /// The paths that were asked for, apart from the token endpoint.
    paths: Arc<Mutex<Vec<String>>>,
}

/// The refresh tokens that still work.
#[derive(Default)]
struct Tokens {
    given: usize,
    good: Option<String>,
}

type Codes = Mutex<HashMap<String, (String, String)>>;

impl Tokens {
    fn answer(
        &mut self,
        play: &Play,
        issuer: &str,
        form: &HashMap<String, String>,
        codes: &Codes,
    ) -> Result<Value, &'static str> {
        let is_first = form["grant_type"] == "authorization_code";
        let nonce = if is_first {
            // Each code works once, and only with its verifier.
            let known = codes.lock().unwrap().remove(&form["code"]);
            let hash = caravel_protocol::messages::sha256(form["code_verifier"].as_bytes());
            let known = known.filter(|(_, challenge)| URL_SAFE_NO_PAD.encode(hash) == *challenge);
            Some(known.ok_or("invalid_grant")?.0)
        } else {
            assert_eq!(form["grant_type"], "refresh_token");
            if let Some(error) = play.refuses {
                return Err(error);
            }
            // Only what was granted.
            assert_eq!(form["scope"], "openid offline_access");
            // As providers do that notice a stolen token: whoever uses one again loses the new one too.
            let is_good = self.good.take().as_ref() == Some(&form["refresh_token"]);
            is_good.then_some(()).ok_or("invalid_grant")?;
            None
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let mut claims = json!({
            "iss": issuer, "aud": "caravel", "sub": "u-1", "nonce": nonce,
            "exp": now.as_secs() + 60, "preferred_username": "Mary",
            "groups": ["helpdesk"],
        });
        for (claim, value) in play.claims.as_object().unwrap() {
            claims[claim] = value.clone();
        }
        let part = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let mut answer = json!({"access_token": "SECRET-TOKEN", "expires_in": play.expires_in, "scope": "openid offline_access"});
        if is_first || play.renews_id {
            answer["id_token"] = json!(format!("{}.{}.x", part(&json!({})), part(&claims)));
        }
        if play.refreshes {
            self.given += 1;
            self.good = Some(format!("SECRET-REFRESH-{}", self.given));
            answer["refresh_token"] = json!(self.good);
        }
        Ok(answer)
    }
}

fn fields(text: &str) -> HashMap<String, String> {
    serde_urlencoded::from_str(text).unwrap()
}

impl Provider {
    fn new(server: &Server) -> Self {
        let key = new_key().unwrap();
        let own = CertificateParams::new(vec!["localhost".into()]).unwrap();
        let own = own.self_signed(&key).unwrap();
        fs::write(server.path("provider.pem"), own.pem()).unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![own.der().clone()],
            PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).unwrap(),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let provider = Self {
            issuer: format!("https://localhost:{port}/realm"),
            play: Arc::new(Mutex::new(Play {
                claims: json!({}),
                userinfo: None,
                graph: (200, json!({"value": []})),
                issuer: None,
                is_down: false,
                refreshes: true,
                expires_in: 3600,
                refuses: None,
                renews_id: true,
            })),
            paths: Arc::default(),
            asked: Arc::default(),
            codes: Arc::default(),
        };
        let (config, issuer) = (Arc::new(config), provider.issuer.clone());
        let (play, asked, codes) = (
            provider.play.clone(),
            provider.asked.clone(),
            provider.codes.clone(),
        );
        let paths = provider.paths.clone();
        std::thread::spawn(move || {
            let mut tokens = Tokens::default();
            for tcp in listener.incoming().flatten() {
                if play.lock().unwrap().is_down {
                    continue;
                }
                let tls = ServerConnection::new(config.clone()).unwrap();
                let mut stream = BufReader::new(StreamOwned::new(tls, tcp));
                let mut head = vec![];
                loop {
                    let mut line = String::new();
                    if stream.read_line(&mut line).unwrap_or(0) < 3 {
                        break;
                    }
                    head.push(line.trim().to_string());
                }
                let Some(first) = head.first() else { continue };
                let header = |name: &str| {
                    let lines = head.iter().filter_map(|line| line.split_once(": "));
                    let mut found = lines.filter(|(n, _)| n.eq_ignore_ascii_case(name));
                    found.next().map(|(_, value)| value.to_string())
                };
                let play = play.lock().unwrap().clone();
                let path = first.split(' ').nth(1).unwrap().to_string();
                let length = header("content-length")
                    .unwrap_or("0".into())
                    .parse()
                    .unwrap();
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let proof = header("authorization").unwrap_or_default();
                if path != "/realm/token" {
                    paths.lock().unwrap().push(path.clone());
                }
                let (status, answer) = match path.as_str() {
                    "/realm/.well-known/openid-configuration" => {
                        let mut answer = json!({
                            "issuer": play.issuer.as_ref().unwrap_or(&issuer),
                            "authorization_endpoint": format!("{issuer}/auth"),
                            "token_endpoint": format!("{issuer}/token"),
                            "scopes_supported": ["openid", "offline_access"],
                        });
                        if play.userinfo.is_some() {
                            answer["userinfo_endpoint"] = json!(format!("{issuer}/userinfo"));
                        }
                        (200, answer)
                    }
                    "/realm/userinfo" => {
                        assert_eq!(proof, "Bearer SECRET-TOKEN");
                        (200, play.userinfo.clone().unwrap())
                    }
                    "/graph/v1.0/me/getMemberObjects" => {
                        assert_eq!(proof, "Bearer SECRET-TOKEN");
                        assert_eq!(body, r#"{"securityEnabledOnly": false}"#);
                        play.graph.clone()
                    }
                    "/realm/token" => {
                        let form = fields(&body);
                        asked.lock().unwrap().push((form.clone(), proof));
                        match tokens.answer(&play, &issuer, &form, &codes) {
                            Ok(answer) => (200, answer),
                            Err(error) => (
                                400,
                                json!({"error": error, "error_description": "SECRET-TOKEN"}),
                            ),
                        }
                    }
                    _ => panic!("{first}"),
                };
                let text = answer.to_string();
                let _ = write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = stream.get_mut().flush();
            }
        });
        provider
    }

    fn claims(&self, claims: Value) {
        self.play.lock().unwrap().claims = claims;
    }

    fn plays(&self, change: impl FnOnce(&mut Play)) {
        change(&mut self.play.lock().unwrap());
    }

    /// How often it was asked with a refresh token.
    fn refreshed(&self) -> usize {
        let asked = self.asked.lock().unwrap();
        let mut refreshed = asked.iter().map(|(form, _)| &form["grant_type"]);
        refreshed
            .by_ref()
            .filter(|grant| *grant == "refresh_token")
            .count()
    }

    fn was_asked_for(&self, path: &str) -> bool {
        self.paths.lock().unwrap().iter().any(|asked| asked == path)
    }
}

const GROUPS: &str = "[web.oidc.groups]\n\"linux admins\" = \"admin\"\nhelpdesk = \"viewer\"\n";

/// A server with this provider, which has not started yet.
fn prepared() -> (Server, Provider) {
    prepared_with(GROUPS)
}

/// The same with other settings that say who may do what.
fn prepared_with(who: &str) -> (Server, Provider) {
    let server = Server::stopped(free_port());
    let provider = Provider::new(&server);
    fs::write(server.path("secret"), format!("{SECRET}\n")).unwrap();
    let mut settings = fs::read_to_string(server.path("server.toml")).unwrap();
    settings += &format!(
        "[web.oidc]\nissuer = {:?}\nclient_id = \"caravel\"\nclient_secret_file = {:?}\nca = {:?}\n\
         name = \"<b>Example\"\nscopes = [\"openid\", \"groups\"]\n{who}",
        provider.issuer,
        server.path("secret"),
        server.path("provider.pem"),
    );
    fs::write(server.path("server.toml"), settings).unwrap();
    (server, provider)
}

/// A server for which an hour is this many seconds, and five minutes a twelfth of that.
fn hurried(seconds: u64) -> (Server, Provider) {
    hurried_with(seconds, "")
}

/// The same with more settings for `[web.oidc]`.
fn hurried_with(seconds: u64, more: &str) -> (Server, Provider) {
    let (mut server, provider) = prepared_with(&format!("{more}\n{GROUPS}"));
    server.environment = vec![("CARAVEL_TEST_HOUR", seconds.to_string())];
    provider.plays(|play| play.expires_in = 1);
    server.start();
    (server, provider)
}

/// Goes to the provider and back, as a browser does.
struct Traveler {
    agent: ureq::Agent,
    web: u16,
    /// The cookie of the attempt.
    cookie: String,
    /// What the server asked the provider for.
    asked: HashMap<String, String>,
}

struct Landed {
    status: u16,
    text: String,
    session: Option<String>,
}

impl Traveler {
    fn leaves(server: &Server, provider: &Provider) -> Self {
        let agent = Client::new(server, None).0;
        let address = format!("https://localhost:{}/sign-in/oidc", server.web);
        let request = agent.get(address).config().max_redirects(0).build();
        let answer = request.call().unwrap();
        assert_eq!(answer.status(), 303);
        let header = |name: &str| answer.headers()[name].to_str().unwrap().to_string();
        let cookie = header("set-cookie");
        assert!(cookie.starts_with("__Host-caravel-oidc="), "{cookie}");
        assert!(cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=900"));
        let to = header("location");
        let (to, query) = to.split_once('?').unwrap();
        assert_eq!(to, format!("{}/auth", provider.issuer));
        let asked = fields(query);
        assert_eq!(asked["scope"], "openid groups offline_access");
        assert_eq!(asked["code_challenge_method"], "S256");
        Self {
            agent,
            web: server.web,
            cookie: cookie.split(';').next().unwrap().into(),
            asked,
        }
    }

    /// The provider lets them in, with this code.
    fn gets(&self, provider: &Provider, code: &str) {
        let known = (
            self.asked["nonce"].clone(),
            self.asked["code_challenge"].clone(),
        );
        provider.codes.lock().unwrap().insert(code.into(), known);
    }

    fn lands(&self, query: &str) -> Landed {
        let address = format!("https://localhost:{}/sign-in/oidc/done?{query}", self.web);
        let mut answer = self
            .agent
            .get(address)
            .header("cookie", &self.cookie)
            .call()
            .unwrap();
        let session = answer.headers().get("set-cookie").map(|cookie| {
            let cookie = cookie.to_str().unwrap();
            assert!(cookie.contains("; SameSite=Strict"), "{cookie}");
            cookie.split(';').next().unwrap().to_string()
        });
        let refreshes = answer.headers().contains_key("refresh");
        let landed = Landed {
            status: answer.status().as_u16(),
            text: answer.body_mut().read_to_string().unwrap(),
            session,
        };
        assert_eq!(
            landed.session.is_some(),
            landed.status == 200,
            "{}",
            landed.text
        );
        assert_eq!(refreshes, landed.status == 200);
        landed
    }

    fn returns(&self, code: &str) -> Landed {
        self.lands(&format!("state={}&code={code}", self.asked["state"]))
    }
}

/// All of it, once.
fn sign_in(server: &Server, provider: &Provider, claims: Value) -> Landed {
    provider.claims(claims);
    let traveler = Traveler::leaves(server, provider);
    traveler.gets(provider, "c");
    traveler.returns("c")
}

fn browser(server: &Server, landed: &Landed) -> Browser {
    let mut browser = Browser::new(server);
    browser.cookie = landed.session.clone();
    browser
}

/// Without the one that `init` made.
fn accounts(server: &Server) -> Vec<Value> {
    let all = server.run(&["admins", "--output", "json"]).ok();
    let mut all: Vec<Value> = serde_json::from_str(&all).unwrap();
    all.retain(|account| account["name"] != "admin");
    all
}

#[test]
fn groups_at_the_provider_decide_who_may_do_what() {
    let (mut server, provider) = prepared();
    server.start();
    let page = Browser::new(&server).get("/sign-in").text;
    assert!(page.contains("Sign in with &lt;b&gt;Example"), "{page}");

    let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
    assert!(mary.get("/").text.contains("mary"));
    assert_eq!(mary.get("/audit").status, 403, "only a viewer");
    let (form, proof) = provider.asked.lock().unwrap()[0].clone();
    assert_eq!(
        form["redirect_uri"],
        format!("https://localhost:{}/sign-in/oidc/done", server.web)
    );
    assert_eq!(
        proof,
        format!("Basic {}", STANDARD.encode("caravel:s3cret+%26+more"))
    );
    assert!(!form.values().any(|value| value.contains("s3cret")));

    // Another role from the next time on, also for what is open. The name stays that of the account.
    let more = json!({"groups": ["helpdesk", "linux admins"], "preferred_username": "hopper"});
    let mut second = browser(&server, &sign_in(&server, &provider, more));
    assert_eq!(
        (second.get("/audit").status, mary.get("/audit").status),
        (200, 200)
    );
    let all = accounts(&server);
    assert_eq!(all.len(), 1);
    assert_eq!(
        (&all[0]["name"], &all[0]["role"]),
        (&json!("mary"), &json!("admin"))
    );
    assert_eq!(
        (&all[0]["oidc"], &all[0]["has_password"]),
        (&json!(true), &json!(false))
    );

    // In no group any more: out, everywhere.
    let none = sign_in(&server, &provider, json!({"groups": ["Helpdesk"]}));
    assert_eq!(none.status, 403);
    assert!(none.text.contains("nothing there says"), "{}", none.text);
    let log = server.log();
    let said = "NoRole, the provider sent the claims aud, exp, groups, iss, nonce, preferred_username, sub; `groups` is [\"Helpdesk\"]";
    assert!(log.contains(said), "{log}");
    assert_eq!(mary.get("/").to, "/sign-in");
    assert_eq!(second.get("/").to, "/sign-in");
    assert!(accounts(&server).is_empty());
    let audit = server.run(&["audit"]).ok();
    for entry in [
        "get account",
        "change role",
        "sign in",
        "lose account",
        "u-1 at https://",
    ] {
        assert!(audit.contains(entry), "no {entry:?}: {audit}");
    }
}

#[test]
fn an_account_here_is_not_taken_over() {
    let (mut server, provider) = prepared();
    server.start();
    let mut mary = signed_in(&server, "mary", "admin");
    let taken = sign_in(&server, &provider, json!({"groups": ["linux admins"]}));
    assert_eq!(taken.status, 403);
    assert!(taken.text.contains("Another account"), "{}", taken.text);
    assert_eq!(mary.get("/audit").status, 200);

    // Nor that of somebody else at the provider who has the same name now.
    let blackbeard = json!({"preferred_username": "blackbeard"});
    let mut blackbeard = browser(&server, &sign_in(&server, &provider, blackbeard));
    let other = json!({"preferred_username": "blackbeard", "sub": "u-2"});
    assert_eq!(sign_in(&server, &provider, other).status, 403);
    assert_eq!(blackbeard.get("/").status, 200);

    // It never gets a password, which would go past the provider.
    server
        .run(&["admins", "reset", "blackbeard"])
        .fails_with("signs in through the provider");
    assert_eq!(blackbeard.get("/").status, 200);
    assert_eq!(Browser::new(&server).sign_in("blackbeard", ""), 403);
    server.run(&["admins", "remove", "blackbeard"]).ok();
    assert_eq!(blackbeard.get("/").to, "/sign-in");
}

#[test]
fn a_sign_in_that_somebody_else_began_is_refused() {
    let (mut server, provider) = prepared();
    server.start();
    let (victim, thief) = (
        Traveler::leaves(&server, &provider),
        Traveler::leaves(&server, &provider),
    );
    thief.gets(&provider, "stolen");
    // The thief sends the victim a link with their own code, to have them work in the wrong account.
    let state = &thief.asked["state"];
    assert_eq!(
        victim.lands(&format!("state={state}&code=stolen")).status,
        403
    );
    assert!(
        provider.asked.lock().unwrap().is_empty(),
        "the provider was not asked"
    );
    for query in [
        "code=stolen",
        "state=&code=stolen",
        "",
        "state=%00&error=%3Cb%3E",
    ] {
        assert_eq!(victim.lands(query).status, 403, "{query}");
    }
    // A stolen code in a sign-in of one's own does not fit the verifier.
    assert_eq!(victim.returns("stolen").status, 502);

    // Without the cookie, and with that of a session.
    let mut stranger = Traveler::leaves(&server, &provider);
    stranger.gets(&provider, "x");
    stranger.cookie = stranger.cookie.replace("-oidc", "");
    assert_eq!(stranger.returns("x").status, 403);

    // The person said no there.
    let refused = victim.lands(&format!(
        "state={}&error=access_denied%1b[31m&error_description=%3Cb%3ECall+555-0199",
        victim.asked["state"]
    ));
    assert_eq!(refused.status, 403);
    assert!(!refused.text.contains("555-0199"));
    let log = server.log();
    assert!(
        log.contains("access_denied") && !log.contains('\u{1b}'),
        "{log}"
    );
}

#[test]
fn a_code_works_once() {
    let (mut server, provider) = prepared();
    server.start();
    let traveler = Traveler::leaves(&server, &provider);
    traveler.gets(&provider, "once");
    assert_eq!(traveler.returns("once").status, 200);
    let again = traveler.returns("once");
    assert_eq!(again.status, 502);
    let log = server.log();
    assert!(log.contains("400 Bad Request invalid_grant"), "{log}");
    assert!(
        !log.contains("SECRET-TOKEN") && !log.contains("s3cret"),
        "{log}"
    );
}

#[test]
fn a_wrong_id_token_lets_nobody_in() {
    let (mut server, provider) = prepared();
    server.start();
    for (claims, why) in [
        (
            json!({"iss": "https://evil.example"}),
            "is of another issuer",
        ),
        (json!({"aud": "another"}), "is for another program"),
        (
            json!({"nonce": "0".repeat(64)}),
            "is not the answer to this sign-in",
        ),
        (json!({"exp": 1}), "has expired"),
        (json!({"sub": null}), "has no `sub`"),
        (
            json!({"preferred_username": "<script>"}),
            "cannot be a name here",
        ),
        (
            json!({"preferred_username": null}),
            "sent no `preferred_username` or `email`",
        ),
    ] {
        assert!(!server.log().contains(why), "{why}");
        let landed = sign_in(&server, &provider, claims.clone());
        assert_eq!(landed.status, 502, "{claims}");
        assert!(server.log().contains(why), "{claims}: {}", server.log());
    }
    assert!(accounts(&server).is_empty());
}

#[test]
fn the_server_works_without_the_provider() {
    let (mut server, provider) = prepared();
    provider.plays(|play| play.is_down = true);
    server.start();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let mut browser = Browser::new(&server);
    assert_eq!(browser.get("/sign-in/oidc").status, 502);
    assert_eq!(blackbeard.get("/").status, 200);

    // One that calls itself something else is not believed, and it works as soon as it is right.
    let mut play = provider.play.lock().unwrap();
    (play.is_down, play.issuer) = (false, Some("https://evil.example".into()));
    drop(play);
    assert_eq!(browser.get("/sign-in/oidc").status, 502);
    assert!(
        server
            .log()
            .contains("the provider calls itself \"https://evil.example\"")
    );
    provider.play.lock().unwrap().issuer = None;
    let mut mary = super::oidc::browser(&server, &sign_in(&server, &provider, json!({})));
    assert_eq!(mary.get("/").status, 200);

    // Without [web.oidc], nobody stays who came that way.
    server.stop();
    let settings = fs::read_to_string(server.path("server.toml")).unwrap();
    let without = settings.split("[web.oidc]").next().unwrap();
    fs::write(server.path("server.toml"), without).unwrap();
    server.start();
    assert_eq!(mary.get("/").to, "/sign-in");
    assert_eq!(blackbeard.get("/").status, 200);
    assert_eq!(browser.get("/sign-in/oidc").to, "/sign-in");
    assert_eq!(browser.get("/sign-in/oidc/done?state=a&code=b").status, 403);
}

#[test]
fn beginning_again_and_again_is_slowed_down() {
    let (mut server, _provider) = prepared();
    server.start();
    let agent = Client::new(&server, None).0;
    let address = format!("https://localhost:{}/sign-in/oidc", server.web);
    let statuses = (0..122).map(|_| {
        let request = agent.get(&address).config().max_redirects(0).build();
        request.call().unwrap().status().as_u16()
    });
    let statuses: Vec<u16> = statuses.collect();
    assert_eq!(
        statuses.iter().filter(|status| **status == 429).count(),
        2,
        "{statuses:?}"
    );
}

#[test]
fn roles_and_mail_addresses_can_give_a_role() {
    let who = "roles_claim = \"realm_access.roles\"\nlogin_claim = \"nickname\"\n\
               [web.oidc.users]\n\"Blackbeard@example.org\" = \"admin\"\n";
    let (mut server, provider) = prepared_with(who);
    server.start();
    let of = |more: Value| {
        let mut claims =
            json!({"nickname": "blackbeard", "groups": ["linux admins"], "roles": ["admin"]});
        for (claim, value) in more.as_object().unwrap() {
            claims[claim] = value.clone();
        }
        claims
    };
    for refused in [
        json!({}),
        json!({"realm_access": {"roles": ["Admin", "admins", "caravel admin"]}}),
        json!({"email": "blackbeard@example.org"}),
        json!({"email": "blackbeard@example.org", "email_verified": false}),
        json!({"email": "eve@example.org", "email_verified": true}),
    ] {
        let landed = sign_in(&server, &provider, of(refused.clone()));
        assert_eq!(landed.status, 403, "{refused}");
        assert!(
            landed.text.contains("nothing there says"),
            "{refused}: {}",
            landed.text
        );
    }
    assert!(accounts(&server).is_empty());
    let role = |claims: Value| {
        let landed = sign_in(&server, &provider, of(claims));
        assert_eq!(landed.status, 200, "{}", landed.text);
        accounts(&server)[0]["role"].clone()
    };
    let viewer = json!({"realm_access": {"roles": ["other", "viewer"]}});
    assert_eq!(role(viewer.clone()), "viewer");
    // The one that may do more counts, wherever it is from.
    let mut both = viewer;
    both["email"] = json!("BLACKBEARD@example.org");
    both["email_verified"] = json!("true");
    assert_eq!(role(both), "admin");
    assert_eq!(accounts(&server)[0]["name"], "blackbeard");
}

#[test]
fn what_the_id_token_lacks_is_asked_for() {
    let (mut server, provider) = prepared();
    provider.plays(|play| play.userinfo = Some(json!({"sub": "u-1", "groups": ["linux admins"]})));
    server.start();
    // It has all that is needed, so what else there is does not count.
    assert_eq!(sign_in(&server, &provider, json!({})).status, 200);
    assert_eq!(accounts(&server)[0]["role"], "viewer");
    assert!(!provider.was_asked_for("/realm/userinfo"));

    assert_eq!(
        sign_in(&server, &provider, json!({"groups": null})).status,
        200
    );
    assert_eq!(accounts(&server)[0]["role"], "admin");
    assert!(provider.was_asked_for("/realm/userinfo"));

    for other in [
        json!({"sub": "u-2", "groups": ["linux admins"]}),
        json!({"groups": ["linux admins"]}),
    ] {
        provider.plays(|play| play.userinfo = Some(other));
        let landed = sign_in(&server, &provider, json!({"groups": null, "sub": "u-3"}));
        assert_eq!(landed.status, 502, "{}", landed.text);
    }
    let log = server.log();
    let said = log
        .matches("the userinfo endpoint answered about somebody else")
        .count();
    assert_eq!(said, 2, "{log}");
    assert_eq!(accounts(&server).len(), 1);
}

#[test]
fn somebody_in_too_many_groups_for_the_id_token() {
    let (mut server, provider) = prepared_with(&format!("roles_claim = \"roles\"\n{GROUPS}"));
    let graph = provider.issuer.replace("/realm", "/graph");
    server.environment = vec![("CARAVEL_TEST_GRAPH", graph)];
    server.start();
    let path = "/graph/v1.0/me/getMemberObjects";
    let overage = json!({
        "groups": null, "_claim_names": {"groups": "src1"},
        "_claim_sources": {"src1": {"endpoint": "https://evil.example/groups"}},
    });
    let sign_in = |more: Value| {
        let mut claims = overage.clone();
        for (claim, value) in more.as_object().unwrap() {
            claims[claim] = value.clone();
        }
        sign_in(&server, &provider, claims)
    };
    // An admin already, so nobody has to be asked.
    assert_eq!(sign_in(json!({"roles": ["admin"]})).status, 200);
    assert!(!provider.was_asked_for(path));

    // It does not work, so nobody gets in with less than they may have, either.
    provider.plays(|play| {
        play.graph = (
            403,
            json!({"error": {"code": "Authorization_RequestDenied"}}),
        )
    });
    assert_eq!(sign_in(json!({"roles": ["viewer"]})).status, 502);
    assert!(provider.was_asked_for(path));
    let log = server.log();
    assert!(log.contains("delegated permission `User.Read`"), "{log}");
    assert!(log.contains("getMemberObjects answered 403"), "{log}");
    provider.plays(|play| {
        let next = "https://evil.example/next";
        play.graph = (
            200,
            json!({"value": ["linux admins"], "@odata.nextLink": next}),
        );
    });
    assert_eq!(sign_in(json!({})).status, 502);
    assert!(server.log().contains("did not send all groups at once"));

    provider.plays(|play| play.graph = (200, json!({"value": ["x", "helpdesk"]})));
    assert_eq!(sign_in(json!({})).status, 200);
    assert_eq!(accounts(&server)[0]["role"], "viewer");
    provider.plays(|play| play.graph = (200, json!({"value": ["linux admins"]})));
    assert_eq!(sign_in(json!({"roles": ["viewer"]})).status, 200);
    assert_eq!(accounts(&server)[0]["role"], "admin");
    provider.plays(|play| play.graph = (200, json!({"value": ["x"]})));
    assert_eq!(sign_in(json!({})).status, 403);
    assert!(accounts(&server).is_empty());
}

#[test]
fn without_microsoft_nobody_is_let_in_with_groups_missing() {
    let (mut server, provider) = prepared();
    server.start();
    let claims = json!({"groups": null, "hasgroups": true});
    assert_eq!(sign_in(&server, &provider, claims).status, 502);
    assert!(
        server.log().contains("the provider left out the groups"),
        "{}",
        server.log()
    );
}

fn moment() {
    sleep(Duration::from_millis(1200));
}

#[test]
fn a_role_that_changes_at_the_provider_changes_here() {
    let (server, provider) = hurried(12);
    let admin = json!({"groups": ["linux admins"]});
    let mut mary = browser(&server, &sign_in(&server, &provider, admin.clone()));
    assert_eq!(mary.get("/audit").status, 200);
    assert_eq!(provider.refreshed(), 0, "not yet");
    let form = mary.token();

    // At the very next request when it is time, also if that is a form.
    provider.claims(json!({}));
    moment();
    let page = mary.post(
        "/waiting/1/approve",
        &[("token", &form), ("fingerprint", "x")],
    );
    assert_eq!(page.status, 403);
    assert!(
        page.text.contains("Only admins may do this"),
        "{}",
        page.text
    );
    assert_eq!(accounts(&server)[0]["role"], "viewer");
    provider.claims(admin);
    moment();
    assert_eq!(mary.get("/audit").status, 200);
    assert_eq!(provider.refreshed(), 2);

    // A new ID token without a claim that says so gives nothing.
    provider.claims(json!({"groups": ["other"]}));
    moment();
    assert_eq!(mary.get("/").to, "/sign-in");
    assert!(accounts(&server).is_empty());
    let audit = server.run(&["audit"]).ok();
    for entry in [
        "change role, role viewer",
        "change role, role admin",
        "lose account",
    ] {
        assert!(audit.contains(entry), "no {entry:?}: {audit}");
    }
    assert!(
        server
            .log()
            .contains("signed out mary, who has no role at the provider any more")
    );
}

#[test]
fn who_is_refused_at_the_provider_is_signed_out() {
    let (server, provider) = hurried(12);
    for (n, error) in ["invalid_grant", "interaction_required"]
        .into_iter()
        .enumerate()
    {
        provider.plays(|play| play.refuses = None);
        let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
        provider.plays(|play| play.refuses = Some(error));
        moment();
        assert_eq!(mary.get("/").to, "/sign-in", "{error}");
        // Their account stays, as they may only have to sign in again.
        assert_eq!(accounts(&server).len(), 1);
        assert!(server.log().contains(&format!(
            "signed out mary: {}/token answered 400",
            provider.issuer
        )));
        assert!(server.log().contains(error));
        // Nor does it come back when the provider is kinder.
        provider.plays(|play| play.refuses = None);
        moment();
        assert_eq!(mary.get("/").to, "/sign-in");
        assert_eq!(provider.refreshed(), n + 1);
    }

    for (claims, why) in [
        (
            json!({"sub": "u-2"}),
            "the new ID token is about somebody else",
        ),
        (
            json!({"aud": "another"}),
            "the ID token is for another program",
        ),
        (
            json!({"iss": "https://evil.example"}),
            "the ID token is of another issuer",
        ),
    ] {
        let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
        provider.claims(claims);
        moment();
        assert_eq!(mary.get("/").to, "/sign-in", "{why}");
        assert!(
            server.log().contains(&format!("signed out mary: {why}")),
            "{}",
            server.log()
        );
        assert_eq!(accounts(&server).len(), 1);
    }
}

#[test]
fn a_refresh_token_is_used_once_by_requests_that_come_together() {
    let (server, provider) = hurried(12);
    let mary = browser(&server, &sign_in(&server, &provider, json!({})));
    for round in 1..=3 {
        moment();
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    let mut tab = Browser::new(&server);
                    tab.cookie = mary.cookie.clone();
                    assert_eq!(tab.get("/").status, 200);
                });
            }
        });
        assert_eq!(provider.refreshed(), round);
    }
    // Each time the newest one.
    let asked = provider.asked.lock().unwrap();
    let used = asked
        .iter()
        .filter_map(|(form, _)| form.get("refresh_token"));
    let used: Vec<&String> = used.collect();
    assert_eq!(
        used,
        ["SECRET-REFRESH-1", "SECRET-REFRESH-2", "SECRET-REFRESH-3"]
    );
    drop(asked);

    // Nothing of it is written anywhere.
    let files = ["data/server.db", "data/server.db-wal", "log"];
    let files = files.map(|name| fs::read(server.path(name)).unwrap_or_default());
    let all = String::from_utf8_lossy(&files.concat()).into_owned();
    assert!(all.contains("mary") && !all.contains("SECRET-"));
}

#[test]
fn a_session_outlives_a_provider_that_is_down_for_a_while() {
    let (server, provider) = hurried(6);
    let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
    provider.plays(|play| play.is_down = true);
    moment();
    assert_eq!(mary.get("/").status, 200);
    assert!(
        server
            .log()
            .contains("asking the provider about mary again"),
        "{}",
        server.log()
    );
    // It is not asked at each request.
    let warnings = || {
        server
            .log()
            .matches("asking the provider about mary again")
            .count()
    };
    let before = warnings();
    for _ in 0..5 {
        assert_eq!(mary.get("/").status, 200);
    }
    assert!(warnings() <= before + 1);

    provider.plays(|play| play.is_down = false);
    moment();
    assert_eq!(mary.get("/").status, 200);
    assert_eq!(provider.refreshed(), 1);

    // A wrong secret is no word about the person either, but does not go on for ever.
    provider.plays(|play| play.refuses = Some("invalid_client"));
    moment();
    assert_eq!(mary.get("/").status, 200);
    sleep(Duration::from_secs(7));
    assert_eq!(mary.get("/").to, "/sign-in");
    let log = server.log();
    assert!(
        log.contains("signed out mary: the provider has not answered for too long"),
        "{log}"
    );
}

#[test]
fn a_restart_ends_the_sessions_of_the_provider_only() {
    let (mut server, provider) = prepared();
    server.start();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
    assert_eq!(
        (blackbeard.get("/").status, mary.get("/").status),
        (200, 200)
    );
    server.stop();
    server.start();
    assert_eq!(blackbeard.get("/").status, 200);
    assert_eq!(mary.get("/").to, "/sign-in");
    assert_eq!(sign_in(&server, &provider, json!({})).status, 200);
}

#[test]
fn a_refresh_without_an_id_token_asks_the_userinfo_endpoint() {
    let (mut server, provider) = prepared();
    server.environment = vec![("CARAVEL_TEST_HOUR", "12".into())];
    provider.plays(|play| {
        play.expires_in = 1;
        play.renews_id = false;
        play.userinfo = Some(json!({"sub": "u-1", "groups": ["linux admins"]}));
    });
    server.start();
    let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
    assert_eq!(mary.get("/audit").status, 403);
    moment();
    assert_eq!(mary.get("/audit").status, 200);
    provider.plays(|play| play.userinfo = Some(json!({"sub": "u-2", "groups": ["linux admins"]})));
    moment();
    assert_eq!(mary.get("/").to, "/sign-in");
    assert!(
        server
            .log()
            .contains("the userinfo endpoint answered about somebody else")
    );
}

#[test]
fn without_a_refresh_token_a_session_lasts_an_hour() {
    let (server, provider) = hurried(4);
    provider.plays(|play| play.refreshes = false);
    let mut mary = browser(&server, &sign_in(&server, &provider, json!({})));
    let page = mary.get("/");
    assert_eq!(page.status, 200);
    // The page goes away with it.
    let page = mary.get("/changes");
    let refresh = page.headers["refresh"].to_str().unwrap();
    let seconds: u64 = refresh
        .strip_suffix("; url=/idle")
        .unwrap()
        .parse()
        .unwrap();
    assert!((4..=6).contains(&seconds), "{refresh}");
    moment();
    assert_eq!(mary.get("/").status, 200, "longer than the access token");
    sleep(Duration::from_secs(4));
    assert_eq!(mary.get("/").to, "/sign-in");
    assert_eq!(provider.refreshed(), 0);
    let log = server.log();
    assert!(
        log.contains("signed out mary: the provider gave no refresh token"),
        "{log}"
    );
}

#[test]
fn a_page_that_is_left_open_does_not_keep_the_session() {
    let server = {
        let mut server = Server::stopped(free_port());
        let settings = fs::read_to_string(server.path("server.toml")).unwrap();
        let settings = settings + "session = \"2h\"\nidle = \"10m\"\n";
        fs::write(server.path("server.toml"), settings).unwrap();
        server.start();
        server
    };
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let later = |began: i64, seen: i64| {
        let database = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
        let sql = "update sessions set began_at = began_at - ?1, seen_at = seen_at - ?2
                   where rowid = (select max(rowid) from sessions)";
        assert_eq!(database.execute(sql, [began, seen]).unwrap(), 1);
    };
    let refresh = |page: &Page| page.headers["refresh"].to_str().unwrap().to_string();
    let seconds =
        |page: &Page| -> i64 { refresh(page).split(';').next().unwrap().parse().unwrap() };
    let page = blackbeard.get("/changes");
    assert!(
        refresh(&page).ends_with("; url=/idle"),
        "{}",
        refresh(&page)
    );
    assert!((600..=602).contains(&seconds(&page)));
    // Somebody may have ticked a box there, or search in it, which the page itself does not know.
    for path in ["/waiting", "/", "/audit"] {
        assert!(
            refresh(&blackbeard.get(path)).ends_with("; url=/idle/form"),
            "{path}"
        );
    }

    later(0, 400);
    let idle = blackbeard.get("/idle");
    assert_eq!(idle.status, 200);
    assert!(idle.text.contains("You are still signed in") && !idle.text.contains("blackbeard"));
    assert!((195..=202).contains(&seconds(&idle)), "{}", refresh(&idle));
    let goes_on = blackbeard.get("/idle/form");
    assert_eq!(goes_on.status, 204);
    // This is how the script of the page knows when to ask again.
    assert!((195..=202).contains(&seconds(&goes_on)));
    later(0, 201);
    // Neither of the two looks counted, so it is over.
    for path in ["/idle", "/idle/form"] {
        let ended = blackbeard.get(path);
        assert_eq!(ended.status, 403);
        assert!(ended.text.contains("You were signed out"), "{}", ended.text);
        assert!(!ended.headers.contains_key("refresh"));
    }
    assert_eq!(blackbeard.get("/").to, "/sign-in");

    // Use keeps it, but not for longer than the longest time, which the page knows too.
    assert_eq!(blackbeard.sign_in("blackbeard", PASSWORD), 303);
    for _ in 0..3 {
        later(2000, 500);
        assert_eq!(blackbeard.get("/").status, 200);
    }
    later(900, 0);
    assert!((295..=302).contains(&seconds(&blackbeard.get("/"))));
    later(301, 0);
    assert_eq!(blackbeard.get("/").to, "/sign-in");
}

/// Runs `menu.js` with a clock and a server that are made up, and prints when it asked, and where it went.
const LEFT_OPEN: &str = r#"
const none = () => {};
const list = { add: none, toggle: none, contains: () => false };
Object.assign(globalThis, {
  document: { documentElement: { classList: list } }, matchMedia: () => ({}), addEventListener: none, window: {},
  location: { pathname: "/", replace: (to) => said.push(to) },
});
const said = [], timers = [];
globalThis.setTimeout = (what, after) => timers.push([what, after]);
const on = (refresh) => ({ status: 204, headers: new Headers(refresh ? { refresh } : {}) });
const answers = [on("302; url=/idle"), on("3602; url=/idle"), null, { status: 503, headers: new Headers() }, on(), { status: 403 }];
globalThis.fetch = async (path) => { said.push(path); const answer = answers.shift(); if (!answer) throw new Error(); return answer; };
await import("./menu.js");
while (timers.length) { const [what, after] = timers.shift(); said.push(after / 1000); await what(); }
console.log(JSON.stringify(said));
"#;

#[test]
fn a_page_with_a_form_goes_away_when_the_session_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let menu = include_str!("../../src/web/menu.js");
    for (name, text) in [
        ("package.json", "{ \"type\": \"module\" }"),
        ("menu.js", menu),
        ("run.js", LEFT_OPEN),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    let Some(said) = node(dir.path()) else { return };
    let ask = "/idle/form";
    // It asks again when the session could be over, at least every 10 minutes, and soon if there was no answer.
    let wanted = serde_json::json!([
        60, ask, 302, ask, 600, ask, 60, ask, 60, ask, 60, ask, "/idle"
    ]);
    assert_eq!(said, wanted);
}
