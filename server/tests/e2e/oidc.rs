//! Signing in through a provider, which is made here, and does what a test tells it to.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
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
    issuer: Option<String>,
    is_down: bool,
}

type Asked = (HashMap<String, String>, String);

struct Provider {
    issuer: String,
    play: Arc<Mutex<Play>>,
    /// The forms that came to the token endpoint, with the header `authorization`.
    asked: Arc<Mutex<Vec<Asked>>>,
    /// The nonce that belongs to each code, and the challenge.
    codes: Arc<Mutex<HashMap<String, (String, String)>>>,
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
                issuer: None,
                is_down: false,
            })),
            asked: Arc::default(),
            codes: Arc::default(),
        };
        let (config, issuer) = (Arc::new(config), provider.issuer.clone());
        let (play, asked, codes) = (
            provider.play.clone(),
            provider.asked.clone(),
            provider.codes.clone(),
        );
        std::thread::spawn(move || {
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
                let answer = if first.starts_with("GET /realm/.well-known/openid-configuration ") {
                    json!({
                        "issuer": play.issuer.as_ref().unwrap_or(&issuer),
                        "authorization_endpoint": format!("{issuer}/auth"),
                        "token_endpoint": format!("{issuer}/token"),
                    })
                } else {
                    assert!(first.starts_with("POST /realm/token "), "{first}");
                    let length = header("content-length").unwrap().parse().unwrap();
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).unwrap();
                    let form = fields(std::str::from_utf8(&body).unwrap());
                    let proof = header("authorization").unwrap_or_default();
                    asked.lock().unwrap().push((form.clone(), proof));
                    // Each code works once, and only with its verifier.
                    let known = codes.lock().unwrap().remove(&form["code"]);
                    let hash = caravel_protocol::messages::sha256(form["code_verifier"].as_bytes());
                    match known {
                        Some((nonce, challenge)) if URL_SAFE_NO_PAD.encode(hash) == challenge => {
                            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
                            let mut claims = json!({
                                "iss": issuer, "aud": "caravel", "sub": "u-1", "nonce": nonce,
                                "exp": now.as_secs() + 60, "preferred_username": "Grace",
                                "groups": ["helpdesk"],
                            });
                            for (claim, value) in play.claims.as_object().unwrap() {
                                claims[claim] = value.clone();
                            }
                            let part = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
                            let token = format!("{}.{}.x", part(&json!({})), part(&claims));
                            json!({"id_token": token, "access_token": "SECRET-TOKEN"})
                        }
                        _ => json!({"error": "invalid_grant", "error_description": "SECRET-TOKEN"}),
                    }
                };
                let status = if answer["error"].is_null() {
                    "200 OK"
                } else {
                    "400 Bad Request"
                };
                let text = answer.to_string();
                let _ = write!(
                    stream.get_mut(),
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n\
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
}

/// A server with this provider, which has not started yet.
fn prepared() -> (Server, Provider) {
    let server = Server::stopped(free_port());
    let provider = Provider::new(&server);
    fs::write(server.path("secret"), format!("{SECRET}\n")).unwrap();
    let mut settings = fs::read_to_string(server.path("server.toml")).unwrap();
    settings += &format!(
        "[web.oidc]\nissuer = {:?}\nclient = \"caravel\"\nsecret_file = {:?}\nca = {:?}\n\
         label = \"<b>Example\"\nscopes = [\"groups\"]\n\
         [web.oidc.groups]\n\"linux admins\" = \"admin\"\nhelpdesk = \"viewer\"\n",
        provider.issuer,
        server.path("secret"),
        server.path("provider.pem"),
    );
    fs::write(server.path("server.toml"), settings).unwrap();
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
        assert_eq!(asked["scope"], "openid profile email groups");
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

fn accounts(server: &Server) -> Vec<Value> {
    serde_json::from_str(&server.run(&["admins", "--output", "json"]).ok()).unwrap()
}

#[test]
fn groups_at_the_provider_decide_who_may_do_what() {
    let (mut server, provider) = prepared();
    server.start();
    let page = Browser::new(&server).get("/sign-in").text;
    assert!(page.contains("Sign in with &lt;b&gt;Example"), "{page}");

    let mut grace = browser(&server, &sign_in(&server, &provider, json!({})));
    assert!(grace.get("/").text.contains("grace"));
    assert_eq!(grace.get("/audit").status, 403, "only a viewer");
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
        (second.get("/audit").status, grace.get("/audit").status),
        (200, 200)
    );
    let all = accounts(&server);
    assert_eq!(all.len(), 1);
    assert_eq!(
        (&all[0]["name"], &all[0]["role"]),
        (&json!("grace"), &json!("admin"))
    );
    assert_eq!(
        (&all[0]["oidc"], &all[0]["has_password"]),
        (&json!(true), &json!(false))
    );

    // In no group any more: out, everywhere.
    let none = sign_in(&server, &provider, json!({"groups": ["Helpdesk"]}));
    assert_eq!(none.status, 403);
    assert!(none.text.contains("in no group"), "{}", none.text);
    assert_eq!(grace.get("/").to, "/sign-in");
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
    let mut grace = signed_in(&server, "grace", "admin");
    let taken = sign_in(&server, &provider, json!({"groups": ["linux admins"]}));
    assert_eq!(taken.status, 403);
    assert!(taken.text.contains("Another account"), "{}", taken.text);
    assert_eq!(grace.get("/audit").status, 200);

    // Nor that of somebody else at the provider who has the same name now.
    let ada = json!({"preferred_username": "ada"});
    let mut ada = browser(&server, &sign_in(&server, &provider, ada));
    let other = json!({"preferred_username": "ada", "sub": "u-2"});
    assert_eq!(sign_in(&server, &provider, other).status, 403);
    assert_eq!(ada.get("/").status, 200);

    // It never gets a password, which would go past the provider.
    server
        .run(&["admins", "reset", "ada"])
        .fails_with("signs in through the provider");
    assert_eq!(ada.get("/").status, 200);
    assert_eq!(Browser::new(&server).sign_in("ada", ""), 403);
    server.run(&["admins", "remove", "ada"]).ok();
    assert_eq!(ada.get("/").to, "/sign-in");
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
        "state={}&error=access_denied%1b[31m&error_description=%3Cb%3ECall+555",
        victim.asked["state"]
    ));
    assert_eq!(refused.status, 403);
    assert!(!refused.text.contains("555"));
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
    for claims in [
        json!({"iss": "https://evil.example"}),
        json!({"aud": "another"}),
        json!({"nonce": "0".repeat(64)}),
        json!({"exp": 1}),
        json!({"sub": null}),
        json!({"preferred_username": "<script>"}),
    ] {
        let landed = sign_in(&server, &provider, claims.clone());
        assert_eq!(landed.status, 502, "{claims}");
    }
    assert!(accounts(&server).is_empty());
}

#[test]
fn the_server_works_without_the_provider() {
    let (mut server, provider) = prepared();
    provider.play.lock().unwrap().is_down = true;
    server.start();
    let mut ada = signed_in(&server, "ada", "admin");
    let mut browser = Browser::new(&server);
    assert_eq!(browser.get("/sign-in/oidc").status, 502);
    assert_eq!(ada.get("/").status, 200);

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
    let mut grace = super::oidc::browser(&server, &sign_in(&server, &provider, json!({})));
    assert_eq!(grace.get("/").status, 200);

    // Without [web.oidc], nobody stays who came that way.
    server.stop();
    let settings = fs::read_to_string(server.path("server.toml")).unwrap();
    let without = settings.split("[web.oidc]").next().unwrap();
    fs::write(server.path("server.toml"), without).unwrap();
    server.start();
    assert_eq!(grace.get("/").to, "/sign-in");
    assert_eq!(ada.get("/").status, 200);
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
