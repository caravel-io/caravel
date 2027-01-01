//! Both programs, run as they are, on a port of this machine.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use caravel_protocol::messages::{Exchange, Join, Proof, Psk, Start, Started, new_key, nonce};
use flate2::{Compression, write::GzEncoder};
use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

#[path = "e2e/backup.rs"]
mod backup;
#[path = "e2e/commands.rs"]
mod commands;
#[path = "e2e/find.rs"]
mod find;
#[path = "e2e/hosting.rs"]
mod hosting;
#[path = "e2e/oidc.rs"]
mod oidc;
#[path = "e2e/online.rs"]
mod online;
#[path = "e2e/releases.rs"]
mod releases;
#[path = "e2e/upgrades.rs"]
mod upgrades;

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(30), "no {what}");
        sleep(Duration::from_millis(50));
    }
}

/// The folder of a server or a host. If the test fails, it shows what they said.
struct Folder(TempDir);

impl Folder {
    fn new() -> Self {
        Self(TempDir::new().unwrap())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for name in ["log", "state/state/server.json"] {
                if let Ok(text) = fs::read_to_string(self.path().join(name)) {
                    eprintln!("--- {}/{name}\n{text}", self.path().display());
                }
            }
        }
    }
}

/// What `run.js` in this folder prints, which is JSON. `None` without node, which is only fine outside of CI.
fn node(dir: &Path) -> Option<Value> {
    let ran = Command::new("node").arg("run.js").current_dir(dir).output();
    let ran = match ran {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && std::env::var_os("CI").is_none() => {
            eprintln!("NOT TESTED: the script, as there is no node here");
            return None;
        }
        ran => ran.unwrap(),
    };
    let problem = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "{problem}");
    Some(serde_json::from_slice(&ran.stdout).unwrap())
}

/// A port that nothing uses. Below the range that the system gives to connections.
fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    loop {
        let port =
            20_000 + (std::process::id() % 1000) as u16 * 10 + NEXT.fetch_add(1, Ordering::Relaxed);
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        // As systemd does, so that the agent can stop what it started.
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
    }
}

struct Ran {
    success: bool,
    output: String,
}

impl Ran {
    fn ok(self) -> String {
        assert!(self.success, "{}", self.output);
        self.output
    }

    fn says(self, text: &str) {
        let output = self.ok();
        assert!(output.contains(text), "no {text:?}: {output}");
    }

    fn fails_with(self, text: &str) {
        assert!(
            !self.success && self.output.contains(text),
            "no {text:?}: {}",
            self.output
        );
    }
}

fn finished(output: Output) -> Ran {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ran {
        success: output.status.success(),
        output: text(&output.stdout) + &text(&output.stderr),
    }
}

struct Server {
    dir: Folder,
    port: u16,
    web: u16,
    running: Option<Program>,
    /// For the server while it runs.
    environment: Vec<(&'static str, String)>,
}

impl Server {
    fn new() -> Self {
        let mut server = Self::stopped(free_port());
        server.start();
        server
    }

    fn stopped(port: u16) -> Self {
        let server = Self {
            dir: Folder::new(),
            port,
            web: free_port(),
            running: None,
            environment: vec![],
        };
        let state = server.path("data");
        let settings = format!(
            "names = [\"localhost\"]\nport = {port}\naddress = \"127.0.0.1\"\nstate_dir = {state:?}\n\
             [web]\nport = {}\naddress = \"127.0.0.1\"\n",
            server.web
        );
        fs::write(server.path("server.toml"), settings).unwrap();
        server.run(&["init", "localhost"]).ok();
        server
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_caravel-server"));
        command
            .args(args)
            .arg("--config")
            .arg(self.path("server.toml"))
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Ran {
        finished(self.command(args).output().unwrap())
    }

    fn start(&mut self) {
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(self.path("log"))
            .unwrap();
        let mut command = self.command(&["run"]);
        command.envs(self.environment.iter().map(|(name, value)| (*name, value)));
        command.stdout(log.try_clone().unwrap()).stderr(log);
        self.running = Some(Program(command.spawn().unwrap()));
        wait_for("server", || {
            TcpStream::connect(("127.0.0.1", self.port)).is_ok()
        });
        // It listens there a moment later.
        let settings = fs::read_to_string(self.path("server.toml")).unwrap();
        if !settings.contains("enabled = false") {
            wait_for("web GUI", || {
                TcpStream::connect(("127.0.0.1", self.web)).is_ok()
            });
        }
    }

    fn stop(&mut self) {
        self.running = None;
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("log")).unwrap()
    }

    fn hosts(&self) -> Vec<Value> {
        let hosts = self.run(&["hosts", "--output", "json"]).ok();
        serde_json::from_str(&hosts).unwrap()
    }

    fn show(&self, name: &str) -> Value {
        serde_json::from_str(&self.run(&["hosts", "show", name, "--output", "json"]).ok()).unwrap()
    }

    fn psk(&self) -> PathBuf {
        self.path("data/psk")
    }

    fn fingerprint(&self) -> String {
        self.run(&["fingerprint"]).ok().trim().into()
    }
}

struct Host {
    dir: Folder,
}

impl Host {
    fn new() -> Self {
        let host = Self { dir: Folder::new() };
        let settings = format!("state_dir = {:?}\ninterval = \"1d\"\n", host.path("state"));
        fs::write(host.path("config.toml"), settings).unwrap();
        host
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let program = Path::new(env!("CARGO_BIN_EXE_caravel-server")).with_file_name("caravel");
        assert!(
            program.exists(),
            "run `cargo build` first, for the program `caravel`"
        );
        let mut command = Command::new(program);
        command
            .args(args)
            .arg("--config")
            .arg(self.path("config.toml"))
            .stdin(Stdio::null());
        command
            .env("HOME", self.dir.path())
            .current_dir(self.dir.path());
        command
    }

    fn run(&self, args: &[&str]) -> Ran {
        finished(self.command(args).output().unwrap())
    }

    /// Join with the pre-shared key.
    fn enroll(&self, server: &Server, name: &str) -> Ran {
        let psk = server.psk();
        self.enroll_with(server, name, &["--psk-file", psk.to_str().unwrap()])
    }

    fn enroll_with(&self, server: &Server, name: &str, more: &[&str]) -> Ran {
        let port = server.port.to_string();
        let mut args = vec![
            "agent",
            "enroll",
            "localhost",
            "--port",
            &port,
            "--name",
            name,
        ];
        args.extend(more);
        self.run(&args)
    }

    fn start(&self) -> Program {
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(self.path("log"))
            .unwrap();
        let mut command = self.command(&["agent", "run"]);
        command.stdout(log.try_clone().unwrap()).stderr(log);
        Program(command.spawn().unwrap())
    }

    fn status(&self) -> Value {
        let status = self.run(&["agent", "status", "--output", "json"]).ok();
        serde_json::from_str::<Value>(&status).unwrap()["server"].take()
    }

    fn waiting(&self) -> usize {
        fs::read_dir(self.path("state/outbox")).map_or(0, |d| d.count())
    }

    fn identity(&self) -> Value {
        serde_json::from_slice(&fs::read(self.path("state/state/identity.json")).unwrap()).unwrap()
    }

    fn set_identity(&self, identity: &Value) {
        fs::write(self.path("state/state/identity.json"), identity.to_string()).unwrap();
    }

    fn apply(&self, code: &str, more: &[&str]) -> Ran {
        fs::write(self.path("x.cvl"), code).unwrap();
        self.run(&[&["apply", "x.cvl"], more].concat())
    }
}

/// Speaks to a server without `caravel`, to send what it never would.
struct Client(ureq::Agent, u16);

impl Client {
    fn new(server: &Server, identity: Option<(&str, &str)>) -> Self {
        use ureq::tls::*;
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let mut tls = TlsConfig::builder()
            .unversioned_rustls_crypto_provider(provider.into())
            .disable_verification(true);
        if let Some((certificate, key)) = identity {
            // One, or a chain.
            let chain: Vec<_> = parse_pem(certificate.as_bytes())
                .map(|item| match item.unwrap() {
                    PemItem::Certificate(certificate) => certificate,
                    _ => panic!("not a certificate"),
                })
                .collect();
            let key = PrivateKey::from_pem(key.as_bytes()).unwrap();
            tls = tls.client_cert(Some(ClientCert::new_with_certs(&chain, key)));
        }
        let config = ureq::Agent::config_builder()
            .tls_config(tls.build())
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)));
        Self(config.build().new_agent(), server.port)
    }

    /// The certificate and key of a host.
    fn of(server: &Server, host: &Host) -> Self {
        let identity = host.identity();
        let text = |key: &str| identity[key].as_str().unwrap().to_string();
        Self::new(server, Some((&text("certificate"), &text("key"))))
    }

    fn post(&self, path: &str, body: &[u8]) -> Result<(u16, String), ureq::Error> {
        let mut answer = self
            .0
            .post(format!("https://localhost:{}/v1/{path}", self.1))
            .send(body)?;
        Ok((
            answer.status().as_u16(),
            String::from_utf8_lossy(&answer.body_mut().read_to_vec()?).into(),
        ))
    }

    fn status(&self, path: &str, body: &[u8]) -> u16 {
        self.post(path, body).unwrap().0
    }
}

fn pack(value: &Value) -> Vec<u8> {
    let mut packed = GzEncoder::new(vec![], Compression::fast());
    packed.write_all(value.to_string().as_bytes()).unwrap();
    packed.finish().unwrap()
}

fn report(run_id: &str) -> Value {
    json!({
        "run_id": run_id, "caravel_version": "1", "mode": "apply", "hostname": "web2",
        "finished_at": "2026-12-27T10:00:00Z", "duration_ms": 5, "status": "changed",
        "summary": {"total":1,"unchanged":0,"changed":1,"would_change":0,"failed":0,"skipped":0},
        "resources": [{"type": "File", "name": "/etc/motd", "status": "changed"}],
        "facts": {"os": {"name": "Debian", "version": "13"}},
    })
}

const FILE: &str =
    "caravel.core.File{ path = facts.caravel.version and \"DIR/a\", content = \"a\" }";

#[test]
fn a_host_with_the_key_joins_and_reports() {
    let (server, host) = (Server::new(), Host::new());
    let said = host.enroll(&server, "Web1").ok();
    assert!(
        said.contains(&format!("joined localhost:{} as web1", server.port)),
        "{said}"
    );
    let settings = fs::read_to_string(host.path("config.toml")).unwrap();
    assert!(
        settings.contains("[server]\nhost = \"localhost\"\nport = "),
        "{settings}"
    );
    assert!(settings.contains("interval = \"1d\""), "{settings}");
    let said = host.enroll(&server, "web1").ok();
    assert!(
        said.contains("has joined") && said.contains("already, as web1"),
        "{said}"
    );
    assert_eq!(server.hosts().len(), 1);

    // A run by hand, one that only checks, and the first one of the agent.
    let code = FILE.replace("DIR", host.dir.path().to_str().unwrap());
    host.apply(&code, &["--check"]).ok();
    host.apply(&code, &[]).ok();
    assert_eq!(host.waiting(), 2);
    let agent = host.start();
    wait_for("three reports", || {
        server.show("web1")["runs"].as_array().unwrap().len() == 3
    });
    let shown = server.show("web1");
    let runs = &shown["runs"];
    assert_eq!(
        (&runs[2]["mode"], &runs[2]["status"]),
        (&json!("check"), &json!("would_change"))
    );
    assert_eq!(
        (&runs[1]["mode"], &runs[1]["status"]),
        (&json!("apply"), &json!("changed"))
    );
    assert_eq!(runs[1]["resources"][0]["type"], "File");
    assert!(shown["facts"]["os"]["name"].is_string() && shown["system"].is_string());
    wait_for("connection", || host.status()["state"] == "connected");
    assert_eq!(host.status()["reports_waiting"], 0);
    let text = host.run(&["agent", "status"]).ok();
    assert!(
        text.contains("server: localhost, connected, as web1\n"),
        "{text}"
    );
    let list = server.run(&["hosts"]).ok();
    assert!(
        list.starts_with("NAME ") && list.contains("\nweb1  managed "),
        "{list}"
    );
    let text = server.run(&["hosts", "show", "web1"]).ok();
    assert!(text.contains("    changed: File /"), "{text}");
    assert!(text.contains("only checked, 1 would change"), "{text}");
    drop(agent);
    assert!(
        !fs::read_to_string(host.path("log"))
            .unwrap()
            .contains("error")
    );

    // Nobody else can read what is secret, and nothing secret is printed.
    let private = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o077 == 0;
    assert!(private(host.path("state/state/identity.json")) && private(host.path("state/outbox")));
    assert!(
        ["psk", "ca.key", "server.db"]
            .iter()
            .all(|f| private(server.path("data").join(f)))
    );
    let psk = fs::read_to_string(server.psk()).unwrap();
    let secret = psk.trim().rsplit('-').next().unwrap();
    assert!(!server.log().contains(secret));
    assert!(!host.identity().to_string().contains(secret));
}

#[test]
fn a_wrong_key_does_not_join() {
    let (server, other, host) = (Server::new(), Server::stopped(free_port()), Host::new());
    let file = host.path("psk");
    let with = |text: &str| {
        fs::write(&file, text).unwrap();
        host.enroll_with(&server, "web1", &["--psk-file", file.to_str().unwrap()])
    };
    // The key of another server.
    with(&fs::read_to_string(other.psk()).unwrap()).fails_with("this is not the right server");
    // One for this server, from before it was changed.
    let old = fs::read_to_string(server.psk()).unwrap();
    server.run(&["psk", "rotate"]).ok();
    with(&old).fails_with("has another pre-shared key");
    with("hunter2").fails_with("this is not a pre-shared key");
    assert!(server.hosts().is_empty());
    assert!(!host.path("state/state/identity.json").exists());
    // The server looks at the new one without a restart.
    let new = server.run(&["psk", "show"]).ok();
    assert_ne!(new, old);
    with(&new).ok();
    // Without a key there has to be something else to go by.
    let host = Host::new();
    host.enroll_with(&server, "web2", &[])
        .fails_with("use --psk-file or --fingerprint");
    let print = other.fingerprint();
    host.enroll_with(&server, "web2", &["--fingerprint", &print])
        .fails_with("not the right server");
    assert_eq!(server.hosts().len(), 1);
}

/// Someone in the middle ends the TLS of the host, and speaks to the real server itself.
#[test]
fn someone_in_the_middle_gains_nothing() {
    let real = Server::new();
    let host = Host::new();
    let port = free_port();
    let dir = TempDir::new().unwrap();
    let evil = caravel_server::ca::Ca::create(dir.path()).unwrap();
    let tls = std::sync::Arc::new(evil.tls(&["localhost".into()]).unwrap());
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let relay = Client::new(&real, None);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let noted = seen.clone();
    let evil_pem = evil.pem.clone();
    let swap = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let swapping = swap.clone();
    std::thread::spawn(move || {
        for tcp in listener.incoming() {
            let connection = rustls::ServerConnection::new(tls.clone()).unwrap();
            let mut stream = rustls::StreamOwned::new(connection, tcp.unwrap());
            let mut request = vec![];
            let mut buffer = [0; 4096];
            // Until the body is there: a JSON object.
            while !request.ends_with(b"}") {
                match stream.read(&mut buffer) {
                    Ok(n) if n > 0 => request.extend(&buffer[..n]),
                    _ => break,
                }
            }
            let text = String::from_utf8_lossy(&request).into_owned();
            noted.lock().unwrap().push(text.clone());
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let path = head
                .split_whitespace()
                .nth(1)
                .unwrap()
                .trim_start_matches("/v1/");
            let (_, mut answer) = relay.post(path, body.as_bytes()).unwrap();
            if swapping.load(Ordering::Relaxed) {
                let mut value: Value = serde_json::from_str(&answer).unwrap();
                value["ca"] = evil_pem.clone().into();
                answer = value.to_string();
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                answer.len()
            );
            let _ = stream.write_all((head + &answer).as_bytes());
        }
    });
    let through = |more: &[&str]| {
        let port = port.to_string();
        host.run(
            &[
                &[
                    "agent",
                    "enroll",
                    "localhost",
                    "--port",
                    &port,
                    "--name",
                    "web1",
                ],
                more,
            ]
            .concat(),
        )
    };
    let psk = real.psk();
    let psk = ["--psk-file", psk.to_str().unwrap()];
    // It passes on what the real server says. The host then wants a certificate of the real CA.
    through(&psk).fails_with("this is another server than the one this host knows");
    let print = real.fingerprint();
    through(&["--fingerprint", &print]).fails_with("this is another server");
    // It says that its own CA is the right one.
    swap.store(true, Ordering::Relaxed);
    through(&psk).fails_with("this is not the right server");
    through(&["--fingerprint", &print]).fails_with("this is not the right server");
    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 4);
    // It never saw a request to join, nor a proof.
    assert!(
        seen.iter()
            .all(|r| !r.contains("proof") && !r.contains("REQUEST")),
        "{seen:?}"
    );
    assert!(real.hosts().is_empty());
}

/// Even someone who has the key, as every new host does, cannot pose as the server.
#[test]
fn having_the_key_does_not_make_a_server() {
    let (real, mut fake, host) = (Server::new(), Server::stopped(free_port()), Host::new());
    let psk = Psk::parse(&fs::read_to_string(real.psk()).unwrap()).unwrap();
    let ca = fs::read(fake.path("data/ca.pem")).unwrap();
    let ca = CertificateDer::from_pem_slice(&ca).unwrap();
    let print = caravel_protocol::messages::Fingerprint::of(&ca);
    // The same secret, with the fingerprint of its own CA.
    let secret = psk.text().rsplit('-').next().unwrap().to_string();
    let forged = format!("cvl1-{}-{secret}", print.to_string().replace('-', ""));
    fs::write(fake.psk(), forged).unwrap();
    fake.start();
    let psk = real.psk();
    host.enroll_with(&fake, "web1", &["--psk-file", psk.to_str().unwrap()])
        .fails_with("this is not the right server");
}

#[test]
fn a_replayed_or_changed_request_is_refused() {
    let server = Server::new();
    let client = Client::new(&server, None);
    let psk = Psk::parse(&fs::read_to_string(server.psk()).unwrap()).unwrap();
    let request = |name: &str| {
        let key = new_key().unwrap();
        let host_nonce = nonce().unwrap();
        let start = serde_json::to_vec(&Start {
            nonce: host_nonce.clone(),
        })
        .unwrap();
        let started: Started =
            serde_json::from_str(&client.post("join/start", &start).unwrap().1).unwrap();
        let ca = CertificateDer::from_pem_slice(started.ca.as_bytes()).unwrap();
        let exchange = Exchange {
            ca: &ca,
            host_nonce: &host_nonce,
            server_nonce: &started.nonce,
        };
        assert!(psk.is_server(&exchange, &started.proof));
        let proof = psk.prove_host(&exchange, &key.subject_public_key_info(), name);
        let request = CertificateParams::default()
            .serialize_request(&key)
            .unwrap()
            .pem()
            .unwrap();
        Join {
            name: name.into(),
            request,
            proof: Some(Proof {
                proof,
                server_nonce: started.nonce,
                host_nonce,
            }),
        }
    };
    let send = |join: &Join| {
        client
            .post("join", &serde_json::to_vec(join).unwrap())
            .unwrap()
    };
    let mut changed = request("web1");
    changed.name = "web2".into();
    assert_eq!(send(&changed).0, 403);
    let good = request("web1");
    assert_eq!(send(&good).0, 200);
    assert_eq!(send(&good).0, 403, "replayed");
    // The proof of one host with the key of another.
    let mut stolen = request("web3");
    stolen.proof = request("web3").proof;
    assert_eq!(send(&stolen).0, 403);
    assert_eq!(server.hosts().len(), 1);
    // After too many tries, this address has to wait.
    (0..30).for_each(|_| drop(send(&good)));
    assert_eq!(send(&good).0, 429);
}

#[test]
fn without_the_key_an_admin_decides() {
    let (mut server, host) = (Server::new(), Host::new());
    let print = server.fingerprint();
    let said = host
        .enroll_with(&server, "web1", &["--fingerprint", &print])
        .ok();
    assert!(said.contains("once an admin approves it"), "{said}");
    let shown = server.hosts()[0].clone();
    assert_eq!(
        (&shown["state"], &shown["replaces"]),
        (&json!("waiting"), &json!(false))
    );
    // Both sides show the same, for people to compare.
    let print = shown["fingerprint"].as_str().unwrap();
    assert!(said.contains(print) && host.run(&["agent", "status"]).ok().contains(print));
    // It waits, also when both are started again, and its reports wait with it.
    host.apply("", &[]).ok();
    let agent = host.start();
    wait_for("the agent", || host.status()["reports_waiting"] == 2);
    assert_eq!(host.status()["state"], "waiting");
    server.stop();
    server.start();
    drop(agent);
    server
        .run(&["hosts", "approve", "web1"])
        .fails_with("--fingerprint");
    let wrong = server.fingerprint();
    server
        .run(&["hosts", "approve", "web1", "--fingerprint", &wrong])
        .fails_with("no host web1");
    server
        .run(&["hosts", "approve", "web9", "--fingerprint", print])
        .fails_with("no host web9");
    let said = server
        .run(&["hosts", "approve", "web1", "--fingerprint", print])
        .ok();
    assert_eq!(said, "approved web1\n");
    let _agent = host.start();
    wait_for("reports", || {
        host.status()["state"] == "connected" && host.waiting() == 0
    });
    assert!(server.show("web1")["runs"].as_array().unwrap().len() >= 2);

    // Another one is refused, and stays out.
    let host = Host::new();
    let ca = server.fingerprint();
    host.enroll_with(&server, "web2", &["--fingerprint", &ca])
        .ok();
    server.run(&["hosts", "refuse", "web2"]).ok();
    let _agent = host.start();
    wait_for("refusal", || host.status()["state"] == "refused");
    assert_eq!(server.show("web2")["state"], "refused");
}

#[test]
fn a_taken_name_needs_an_admin_also_with_the_key() {
    let (server, old, new) = (Server::new(), Host::new(), Host::new());
    old.enroll(&server, "web1").ok();
    let old_agent = old.start();
    wait_for("report", || {
        old.waiting() == 0 && !server.show("web1")["runs"][0].is_null()
    });
    let said = new.enroll(&server, "web1").ok();
    assert!(
        said.contains("the server has another host that is called web1"),
        "{said}"
    );
    assert_eq!(
        Client::of(&server, &old).status("hello", b""),
        204,
        "the old one is still in"
    );
    let list = server.run(&["hosts"]).ok();
    assert!(
        list.contains("waiting, name is taken") && list.contains("managed"),
        "{list}"
    );
    let print = new.status()["fingerprint"].as_str().unwrap().to_string();
    server
        .run(&["hosts", "approve", "web1", "--fingerprint", &print])
        .ok();
    assert_eq!(server.hosts().len(), 1);
    assert!(
        !server.show("web1")["runs"][0].is_null(),
        "the runs are kept"
    );
    assert_eq!(Client::of(&server, &old).status("hello", b""), 403);
    drop(old_agent);
    let _agent = new.start();
    wait_for("the new one", || new.status()["state"] == "connected");
}

#[test]
fn a_removed_host_is_out_at_once_and_can_join_again() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let client = Client::of(&server, &host);
    let id = |n: u8| format!("00000000-0000-0000-0000-0000000000{n:02}");
    assert_eq!(client.status("reports", &pack(&report(&id(1)))), 204);
    // On the same connection.
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    for path in ["hello", "reports", "renew"] {
        assert_eq!(client.status(path, &pack(&report(&id(2)))), 403, "{path}");
    }
    assert!(server.hosts().is_empty());
    let agent = host.start();
    wait_for("the news", || host.status()["state"] == "removed");
    drop(agent);
    host.enroll(&server, "web1").ok();
    assert_eq!(server.show("web1")["runs"], json!([]));
}

#[test]
fn a_host_speaks_only_for_itself() {
    let (server, one, two) = (Server::new(), Host::new(), Host::new());
    one.enroll(&server, "web1").ok();
    two.enroll(&server, "web2").ok();
    let id = "00000000-0000-0000-0000-000000000001";
    // It says that it is web2, in the report and in the address.
    let client = Client::of(&server, &one);
    assert_eq!(client.status("reports", &pack(&report(id))), 204);
    assert_eq!(client.status("reports?host=web2", &pack(&report(id))), 204);
    assert_eq!(server.show("web2")["runs"], json!([]));
    assert_eq!(
        server.show("web1")["runs"].as_array().unwrap().len(),
        1,
        "stored once"
    );
    // The same run ID from another host is another run.
    assert_eq!(
        Client::of(&server, &two).status("reports", &pack(&report(id))),
        204
    );
    assert_eq!(server.show("web2")["runs"].as_array().unwrap().len(), 1);

    // Without a certificate, with one of its own making, and with one of another CA.
    let nobody = Client::new(&server, None);
    for path in ["hello", "reports", "renew"] {
        assert_eq!(nobody.status(path, b"{}"), 401);
    }
    let key = new_key().unwrap();
    let own = CertificateParams::default()
        .self_signed(&key)
        .unwrap()
        .pem();
    let forger = Client::new(&server, Some((&own, &key.serialize_pem())));
    assert!(forger.post("hello", b"").is_err());
    let other = Server::new();
    let foreign = Host::new();
    foreign.enroll(&other, "web1").ok();
    assert!(Client::of(&server, &foreign).post("hello", b"").is_err());
    // The certificate of a host cannot sign others.
    let identity = one.identity();
    let certificate =
        CertificateDer::from_pem_slice(identity["certificate"].as_str().unwrap().as_bytes());
    let issuer = rcgen::Issuer::from_ca_cert_der(
        &certificate.unwrap(),
        KeyPair::from_pem(identity["key"].as_str().unwrap()).unwrap(),
    );
    let mut params = CertificateParams::default();
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ClientAuth];
    let signed = params.signed_by(&key, &issuer.unwrap()).unwrap().pem();
    let chain = format!("{signed}{}", identity["certificate"].as_str().unwrap());
    for sent in [&signed, &chain] {
        let forger = Client::new(&server, Some((sent, &key.serialize_pem())));
        assert!(forger.post("hello", b"").is_err());
    }
}

#[test]
fn rubbish_does_no_harm() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let (client, nobody) = (Client::of(&server, &host), Client::new(&server, None));
    let deep = format!("{}{}", "[".repeat(8000), "]".repeat(8000));
    for body in ["", "{}", "null", "\0\0", "{\"nonce\": \"x\"}", &deep] {
        assert_eq!(
            nobody.status("join/start", body.as_bytes()),
            400,
            "{body:.20}"
        );
        assert_eq!(client.status("reports", body.as_bytes()), 400, "{body:.20}");
        assert_eq!(client.status("renew", body.as_bytes()), 400, "{body:.20}");
    }
    let too_large = |r: Result<(u16, String), ureq::Error>| match r {
        Ok((status, _)) => status == 413,
        // The server hung up before all of it was sent.
        Err(e) => matches!(e, ureq::Error::Io(_)),
    };
    assert!(too_large(nobody.post("join", &vec![b' '; 100_000])));
    assert!(too_large(client.post("reports", &vec![0; 3_000_000])));
    // 100 MB of spaces, in 100 KB.
    let mut bomb = GzEncoder::new(vec![], Compression::best());
    bomb.write_all(&vec![b' '; 100_000_000]).unwrap();
    assert_eq!(client.status("reports", &bomb.finish().unwrap()), 400);
    assert_eq!(client.status("nothing/here", b""), 404);
    // Not TLS at all.
    let mut raw = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
    raw.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();

    // What a hostile host says cannot act on the terminal of an admin.
    let mut report = report("00000000-0000-0000-0000-000000000009");
    report["facts"]["os"]["name"] = "\x1b[2Jevil\u{9b}1m\u{202e}".into();
    report["caravel_version"] = "\x1b]0;x\x07".into();
    report["error"] = "\x1b[31m\nweb9  joined".into();
    report["resources"][0]["name"] = "\x1b[H\u{9b}".into();
    assert_eq!(client.status("reports", &pack(&report)), 204);
    for args in [
        &["hosts"][..],
        &["hosts", "show", "web1"],
        &["hosts", "--output", "json"],
        &["hosts", "show", "web1", "--output", "json"],
    ] {
        let output = server.run(args).ok();
        assert!(output.contains("evil"));
        let odd = |c: char| (c.is_control() && c != '\n') || c == '\u{202e}';
        assert!(!output.contains(odd), "{output:?}");
        assert!(!output.contains("\nweb9"), "{output}");
    }
    assert_eq!(
        server.show("web1")["facts"]["os"]["name"],
        "\x1b[2Jevil\u{9b}1m\u{202e}"
    );
    assert_eq!(client.status("hello", b""), 204, "still there");
    // One host cannot keep the server busy.
    for _ in 0..600 {
        client.status("hello", b"");
    }
    assert_eq!(client.status("hello", b""), 429);
}

#[test]
fn packages_are_known_until_the_host_says_no() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    server
        .run(&["packages", "--hosts", "web1,db*"])
        .fails_with("there is no host \"db*\"");
    server
        .run(&["packages"])
        .fails_with("required arguments were not provided");
    server
        .run(&["packages", "--hosts", "web1"])
        .says("no list of packages from web1");
    let client = Client::of(&server, &host);
    let mut run = 0;
    let mut send = |packages: Value| {
        run += 1;
        let mut report = report(&format!("00000000-0000-0000-0000-{run:012}"));
        report["packages"] = packages;
        client.status("reports", &pack(&report))
    };
    let package =
        |name: &str, version: &str| json!({"name": name, "version": version, "arch": "all"});
    let evil = "evil\x1b[2J\nweb9  openssl";
    assert_eq!(
        send(json!([
            package("openssl", "3.5"),
            package(evil, "1\u{202e}")
        ])),
        204
    );
    for args in [
        &["packages", "--hosts", "WEB1"][..],
        &["packages", "--hosts", "web*", "--output", "json"],
        &["packages", "*"],
        &["packages", "*", "--output", "json"],
    ] {
        let output = server.run(args).ok();
        assert!(
            output.contains("evil") && output.contains("3.5"),
            "{output}"
        );
        let odd = |c: char| (c.is_control() && c != '\n') || c == '\u{202e}';
        assert!(
            !output.contains(odd) && !output.contains("\nweb9"),
            "{output:?}"
        );
    }
    let found = server
        .run(&["packages", "openssl", "--output", "json"])
        .ok();
    let found: Value = serde_json::from_str(&found).unwrap();
    let expected = json!([{"host": "web1", "name": "openssl", "version": "3.5", "arch": "all"}]);
    assert_eq!(found, expected);
    // A host without a list is named, as nothing is known about it. Not in the JSON.
    let other = Host::new();
    other.enroll(&server, "web2").ok();
    let all = server.run(&["packages", "openssl"]).ok();
    assert!(
        all.contains("no list of packages from web2") && all.contains("web1"),
        "{all}"
    );
    let one = server.run(&["packages", "openssl", "--hosts", "web1"]).ok();
    assert!(!one.contains("web2"), "{one}");
    // Rubbish is refused, and changes nothing.
    for bad in [json!("x"), json!([1]), json!([{"name": "x"}])] {
        assert_eq!(send(bad), 400);
    }
    let still = server.run(&["packages", "openssl"]).ok();
    assert!(still.contains("web1"), "{still}");
    assert_eq!(send(Value::Null), 204);
    server
        .run(&["packages", "openssl"])
        .says("no list of packages from web1, web2");

    // Joining again does not turn it on.
    let port = server.port.to_string();
    let off = [
        "config",
        "set",
        "server.package_info",
        "false",
        "server.port",
        "1",
    ];
    host.run(&off).ok();
    host.enroll(&server, "web1").ok();
    let settings = fs::read_to_string(host.path("config.toml")).unwrap();
    assert!(settings.contains("package_info = false"), "{settings}");
    assert!(settings.contains(&format!("port = {port}")), "{settings}");
}

#[test]
fn an_agent_that_has_not_joined_says_so() {
    let (server, host) = (Server::new(), Host::new());
    let settings = fs::read_to_string(host.path("config.toml")).unwrap();
    let section = format!("[server]\nhost = \"localhost\"\nport = {}\n", server.port);
    fs::write(host.path("config.toml"), settings + &section).unwrap();
    let agent = host.start();
    let log = || fs::read_to_string(host.path("log")).unwrap();
    wait_for("the warning", || log().contains("sends no reports"));
    drop(agent);

    host.enroll(&server, "web1").ok();
    // Nothing is connected without the agent.
    host.run(&["agent", "status"])
        .says("server: localhost, joined, as web1\n");
    let agent = host.start();
    wait_for("the agent", || host.status()["online"] == true);
    assert_eq!(log().matches("sends no reports").count(), 1);
    drop(agent);
}

#[test]
fn reports_wait_while_the_server_is_down() {
    let (mut server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    server.stop();
    let agent = host.start();
    wait_for("trouble", || host.status()["state"] == "unreachable");
    // A run does not wait for the network.
    for n in 0..3 {
        host.apply(&format!("print({n})"), &[]).ok();
    }
    wait_for("the count", || host.waiting() == 4);
    let text = host.run(&["agent", "status"]).ok();
    assert!(
        text.contains("server: localhost, unreachable since "),
        "{text}"
    );
    assert!(text.contains("reports waiting"), "{text}");
    drop(agent);
    // The newest hundred are kept.
    let outbox = host.path("state/outbox");
    for n in 0..120 {
        fs::write(outbox.join(format!("{n:015}-old.gz")), "x").unwrap();
    }
    host.apply("print(3)", &[]).ok();
    assert_eq!(host.waiting(), 100);
    assert!(!outbox.join(format!("{:015}-old.gz", 0)).exists());
    server.start();
    let _agent = host.start();
    // The old ones are rubbish, which must not keep the others waiting.
    wait_for("the reports", || host.waiting() == 0);
    let finished: Vec<String> = server.show("web1")["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| run["finished_at"].as_str().unwrap().to_string())
        .collect();
    assert!(finished.len() >= 5);
    assert!(
        finished.is_sorted_by(|a, b| a >= b),
        "oldest first: {finished:?}"
    );
}

#[test]
fn certificates_are_renewed_with_a_new_key() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let old_client = Client::of(&server, &host);
    let mut old = host.identity();
    old["certified_at"] = "2026-01-01T00:00:00Z".into();
    host.set_identity(&old);
    let _agent = host.start();
    wait_for("a new key", || host.identity()["key"] != old["key"]);
    wait_for("a connection", || {
        host.status()["state"] == "connected"
            && Client::of(&server, &host).status("hello", b"") == 204
    });
    assert_eq!(
        old_client.status("hello", b""),
        403,
        "the old key still works"
    );
    assert_eq!(
        server.show("web1")["fingerprint"],
        host.status()["fingerprint"]
    );
}

#[test]
fn an_agent_that_is_killed_takes_the_connection_along() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let mut agent = host.start();
    wait_for("the report", || !server.show("web1")["runs"][0].is_null());
    agent.0.kill().unwrap();
    agent.0.wait().unwrap();
    // Another one can take over.
    wait_for("the end", || {
        let mut connect = host
            .command(&["agent", "connect"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        sleep(Duration::from_millis(500));
        let runs = connect.try_wait().unwrap().is_none();
        let _ = connect.kill();
        let _ = connect.wait();
        runs
    });
}

#[test]
fn what_admins_do_is_in_the_audit_log() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    server.run(&["psk", "show"]).ok();
    server.run(&["psk", "rotate"]).ok();
    server.run(&["hosts", "remove", "web1"]).fails_with("--yes");
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    let log = server.run(&["audit", "--output", "json"]).ok();
    let log: Vec<Value> = serde_json::from_str(&log).unwrap();
    let actions: Vec<&str> = log.iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert_eq!(
        actions,
        [
            "add admin",
            "start server",
            "join",
            "show psk",
            "rotate psk",
            "remove host"
        ]
    );
    assert!(log.iter().all(|e| !e["who"].as_str().unwrap().is_empty()));
    let text = server.run(&["audit", "--lines", "1"]).ok();
    assert!(
        text.contains(", command line: remove host web1, fingerprint "),
        "{text}"
    );
    assert_eq!(text.lines().count(), 1);
}

// --- the web GUI -----------------------------------------------------------

/// A browser without any manners: it sends exactly what it is told to.
struct Browser {
    agent: ureq::Agent,
    port: u16,
    cookie: Option<String>,
}

struct Page {
    status: u16,
    to: String,
    text: String,
    headers: ureq::http::HeaderMap,
}

const PASSWORD: &str = "seven dry ship biscuits";

impl Browser {
    fn new(server: &Server) -> Self {
        Self {
            agent: Client::new(server, None).0,
            port: server.web,
            cookie: None,
        }
    }

    fn read(&mut self, answer: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Page {
        let mut answer = answer.unwrap();
        let headers = answer.headers().clone();
        let text = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string());
        if let Some(cookie) = text("set-cookie") {
            for part in ["Path=/", "Secure", "HttpOnly", "SameSite=Strict"] {
                assert!(cookie.contains(&format!("; {part}")), "{cookie}");
            }
            self.cookie = Some(cookie.split(';').next().unwrap().into());
        }
        let csp = text("content-security-policy").unwrap();
        // The files of this server, and the script of the menu by its hash. Nothing else is.
        let menu = include_str!("../src/web/menu.js");
        let hash = BASE64.encode(Sha256::digest(menu));
        assert!(csp.starts_with("default-src 'none';"), "{csp}");
        assert!(
            csp.contains(&format!(
                "; script-src 'self' 'sha256-{hash}'; connect-src 'self'; "
            )),
            "{csp}"
        );
        assert!(
            !csp.contains("unsafe") && csp.matches("script").count() == 1,
            "{csp}"
        );
        let mut html = answer.body_mut().read_to_string().unwrap();
        // Without our own, so that a test can look for any other script.
        for (name, script) in [
            ("hosts", include_str!("../src/web/hosts.js")),
            ("logbook", include_str!("../src/web/logbook.js")),
        ] {
            let hash = &hex::encode(Sha256::digest(script))[..12];
            let tag = format!("<script type=\"module\" src=\"/fixed/{name}.js?{hash}\"></script>");
            html = html.replacen(&tag, "", 1);
        }
        Page {
            status: answer.status().as_u16(),
            to: text("location").unwrap_or_default(),
            text: html.replacen(&format!("<script>{menu}</script>"), "", 1),
            headers,
        }
    }

    fn get(&mut self, path: &str) -> Page {
        let mut request = (self.agent)
            .get(format!("https://localhost:{}{path}", self.port))
            .config()
            .max_redirects(0)
            .build();
        if let Some(cookie) = &self.cookie {
            request = request.header("cookie", cookie);
        }
        let answer = request.call();
        self.read(answer)
    }

    fn post_from(&mut self, origin: Option<&str>, path: &str, form: &[(&str, &str)]) -> Page {
        let mut request = (self.agent)
            .post(format!("https://localhost:{}{path}", self.port))
            .config()
            .max_redirects(0)
            .build();
        if let Some(cookie) = &self.cookie {
            request = request.header("cookie", cookie);
        }
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        let answer = request.send_form(form.iter().copied());
        self.read(answer)
    }

    fn post(&mut self, path: &str, form: &[(&str, &str)]) -> Page {
        let origin = format!("https://localhost:{}", self.port);
        self.post_from(Some(&origin), path, form)
    }

    /// The secret in the forms of a page.
    fn token(&mut self) -> String {
        let page = self.get("/account").text;
        let (_, rest) = page.split_once("name=\"token\" value=\"").unwrap();
        rest[..64].into()
    }

    fn sign_in(&mut self, name: &str, password: &str) -> u16 {
        self.post("/sign-in", &[("name", name), ("password", password)])
            .status
    }
}

/// The path of the link that a command printed.
fn link(said: &str) -> String {
    let link = said.lines().find(|l| l.contains("/welcome/")).unwrap();
    link[link.find("/welcome/").unwrap()..].trim().into()
}

/// Someone who is signed in.
fn signed_in(server: &Server, name: &str, role: &str) -> Browser {
    let link = link(&server.run(&["admins", "add", name, "--role", role]).ok());
    let mut browser = Browser::new(server);
    let page = browser.post(&link, &[("password", PASSWORD), ("again", PASSWORD)]);
    assert_eq!((page.status, page.to.as_str()), (303, "/"));
    browser
}

#[test]
fn init_makes_the_first_account_once() {
    let server = Server::stopped(free_port());
    fs::remove_dir_all(server.path("data")).unwrap();
    let said = server.run(&["init", "localhost"]).ok();
    assert!(said.contains("created the account admin"), "{said}");
    let first = link(&said);
    let mut server = server;
    server.start();
    let mut admin = Browser::new(&server);
    let form = [("password", PASSWORD), ("again", PASSWORD)];
    assert_eq!(admin.post(&first, &form).status, 303);
    // Tokens are for it unless something else is said.
    server
        .run(&["tokens", "add", "ci", "--publish", "web"])
        .ok();
    let list = server.run(&["tokens"]).ok();
    assert!(list.contains("admin  ci"), "{list}");

    // Neither the password nor an account that was removed changes by another `init`.
    let again = server.run(&["init", "localhost"]).ok();
    assert!(!again.contains("/welcome/"), "{again}");
    assert_eq!(admin.get("/").status, 200);
    server.run(&["admins", "remove", "admin"]).ok();
    server.run(&["init", "localhost"]).ok();
    assert!(server.run(&["admins"]).ok().contains("nobody"));
}

#[test]
fn a_link_works_once_and_a_session_ends_when_it_should() {
    let server = Server::new();
    let said = server.run(&["admins", "add", "Blackbeard"]).ok();
    assert!(said.contains("SHA-256 fingerprint"), "{said}");
    server
        .run(&["admins", "add", "blackbeard"])
        .fails_with("already");
    server.run(&["admins", "add", "<b>"]).fails_with("letters");
    let link = link(&said);
    let mut blackbeard = Browser::new(&server);
    // A chat that shows a preview does not use it up.
    for _ in 0..2 {
        let page = blackbeard.get(&link);
        assert!(page.status == 200 && page.text.contains("<strong>blackbeard</strong>"));
        assert_eq!(page.headers["cache-control"], "no-store");
    }
    for (one, two) in [("short", "short"), (PASSWORD, "another long password")] {
        let page = blackbeard.post(&link, &[("password", one), ("again", two)]);
        assert!(page.text.contains("class=\"bad\""), "{}", page.text);
        assert!(blackbeard.cookie.is_none());
    }
    // Nobody has a password yet, so there is none to sign in with.
    assert_eq!(blackbeard.sign_in("blackbeard", ""), 403);
    let form = [("password", PASSWORD), ("again", PASSWORD)];
    assert_eq!(blackbeard.post(&link, &form).status, 303);
    assert_eq!(blackbeard.get("/").status, 200);

    // Someone found it in the history of the chat.
    let mut thief = Browser::new(&server);
    assert_eq!(thief.get(&link).status, 404);
    assert_eq!(thief.post(&link, &form).status, 404);
    for (name, password) in [
        ("blackbeard", "seven dry ship biscuitS"),
        ("calico", PASSWORD),
    ] {
        assert_eq!(thief.sign_in(name, password), 403);
    }
    assert!(thief.cookie.is_none());

    // Signing out ends the session itself, and not only the cookie.
    let (old, token) = (blackbeard.cookie.clone(), blackbeard.token());
    assert_eq!(
        blackbeard.post("/sign-out", &[("token", &token)]).to,
        "/sign-in"
    );
    blackbeard.cookie = old;
    assert_eq!(blackbeard.get("/").to, "/sign-in");
    assert_eq!(blackbeard.sign_in("BLACKBEARD", PASSWORD), 303);

    let said = server.run(&["admins", "reset", "blackbeard"]).ok();
    assert_eq!(blackbeard.get("/").to, "/sign-in", "signed out at once");
    let link = self::link(&said);
    assert_eq!(blackbeard.post(&link, &form).status, 303);
    server.run(&["admins", "remove", "blackbeard"]).ok();
    assert_eq!(blackbeard.get("/").to, "/sign-in");
    assert!(!server.run(&["admins"]).ok().contains("blackbeard"));
    server.run(&["admins", "remove", "admin"]).ok();
    assert!(server.run(&["admins"]).ok().contains("nobody"));

    // No secret is in the log or in the database, also not of somebody who is signed in.
    let calico = signed_in(&server, "bobby", "viewer");
    let session = calico
        .cookie
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_string();
    assert_eq!(session.len(), 64);
    let database = fs::read(server.path("data/server.db")).unwrap();
    let wal = fs::read(server.path("data/server.db-wal")).unwrap_or_default();
    let all = String::from_utf8_lossy(&[database, wal].concat()).into_owned() + &server.log();
    for secret in [
        PASSWORD,
        link.trim_start_matches("/welcome/"),
        &token,
        &session,
    ] {
        assert!(!all.contains(secret), "{secret}");
    }
    assert!(
        server
            .log()
            .contains("could not sign in as an unknown name")
    );
    assert!(!server.log().contains("calico "));
}

#[test]
fn nobody_gets_anything_without_signing_in() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let mut stranger = Browser::new(&server);
    let mut made_up = Browser::new(&server);
    made_up.cookie = Some(format!("__Host-caravel={}", "a".repeat(64)));
    // The certificate of a host is worth nothing here.
    let mut of_host = Browser::new(&server);
    of_host.agent = Client::of(&server, &host).0;
    for browser in [&mut stranger, &mut made_up, &mut of_host] {
        for path in [
            "/",
            "/hosts/web1",
            "/hosts/none",
            "/changes",
            "/waiting",
            "/modules",
            "/updates",
            "/updates/check",
            "/audit",
        ] {
            let page = browser.get(path);
            assert_eq!((page.status, page.to.as_str()), (303, "/sign-in"), "{path}");
            assert!(!page.text.contains("web1"));
        }
        for path in [
            "/sign-out",
            "/waiting/1/approve",
            "/waiting/1/refuse",
            "/updates/check",
            "/updates/server",
        ] {
            assert_eq!(browser.post(path, &[("token", "x")]).status, 403, "{path}");
        }
        assert_eq!(browser.get("/x").status, 404);
    }
    // And the pages are not on the port of the hosts.
    let mut other = Client::new(&server, None);
    other.1 = server.port;
    let page = other
        .0
        .get(format!("https://localhost:{}/", other.1))
        .call();
    assert_eq!(page.unwrap().status().as_u16(), 404);
}

/// Each address is in the code with the right that it takes, and nothing else would notice a wrong one.
#[test]
fn a_viewer_gets_only_what_is_for_viewers() {
    // Everybody who is signed in gets these.
    let for_viewers = [
        "GET /",
        "GET /account",
        "GET /account/tokens/add",
        "GET /changes",
        "GET /commands",
        "GET /commands/{id}",
        "GET /find/facts",
        "GET /find/hosts",
        "GET /find/list",
        "GET /hosts/{name}",
        "GET /idle",
        "GET /idle/form",
        "GET /modules",
        "GET /waiting",
        "POST /account/sign-out-others",
        "POST /account/tokens/add",
        "POST /account/tokens/remove",
    ];
    let code = include_str!("../src/web/mod.rs");
    let (open, routes) = code.split_once("Every page is in one of these").unwrap();
    let paths = |code: &str| -> std::collections::BTreeSet<String> {
        let paths = code.split(".route(").skip(1);
        let paths = paths.map(|rest| rest.split(',').next().unwrap().trim());
        let paths = paths.map(|path| match path {
            "IDLE" => "/idle".to_string(),
            "IDLE_WITH_FORM" => "/idle/form".to_string(),
            text => text.trim_matches('"').to_string(),
        });
        paths.filter(|path| !path.starts_with("/fixed/")).collect()
    };
    // What takes no session at all.
    let open: Vec<String> = paths(open).into_iter().collect();
    assert_eq!(
        open,
        ["/sign-in", "/sign-in/oidc", "/welcome/{link}", "oidc::BACK"]
    );
    let all = paths(routes);
    assert!(
        all.len() > 25 && all.iter().all(|path| path.starts_with('/')),
        "{all:?}"
    );

    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let mut viewer = signed_in(&server, "vic", "viewer");
    for path in &all {
        let real = path
            .replace("{name}", "web1")
            .replace("{host}", "web1")
            .replace("{number}", "1")
            .replace("{id}", "00000000000000000000000000000000")
            .replace("{link}", "nothing");
        for method in ["GET", "POST"] {
            let asked = format!("{method} {path}");
            // This one ends the session, and is tried elsewhere.
            if asked == "POST /sign-out" {
                continue;
            }
            let token = viewer.token();
            let page = match method {
                "GET" => viewer.get(&real),
                _ => viewer.post(&real, &[("token", &token)]),
            };
            if page.status == 405 {
                continue;
            }
            let refused = page.status == 403 && page.text.contains("Only admins may do this");
            assert_eq!(
                !refused,
                for_viewers.contains(&&*asked),
                "{asked}: {} {}",
                page.status,
                page.text
            );
        }
    }
}

#[test]
fn an_admin_lets_hosts_in_and_a_viewer_does_not() {
    let (server, one, two) = (Server::new(), Host::new(), Host::new());
    let print = server.fingerprint();
    one.enroll_with(&server, "web1", &["--fingerprint", &print])
        .ok();
    two.enroll_with(&server, "web2", &["--fingerprint", &print])
        .ok();
    let number = |name: &str| {
        // What the page has.
        let mut browser = signed_in(&server, &format!("helper-{name}"), "admin");
        let page = browser.get("/waiting").text;
        let (_, rest) = page
            .split_once(&format!("<strong>{name}</strong>"))
            .unwrap();
        let (_, rest) = rest.split_once("/waiting/").unwrap();
        let number = rest.split('/').next().unwrap().to_string();
        let (_, rest) = rest.split_once("name=\"fingerprint\" value=\"").unwrap();
        (number, rest[..39].to_string())
    };
    let ((first, first_print), (second, second_print)) = (number("web1"), number("web2"));
    let approve = format!("/waiting/{first}/approve");

    let mut viewer = signed_in(&server, "vic", "viewer");
    let page = viewer.get("/waiting");
    assert!(page.text.contains("web1") && !page.text.contains("approve"));
    assert_eq!(viewer.get("/audit").status, 403);
    let token = viewer.token();
    let form = |token| {
        [
            ("token", token),
            ("fingerprint", first_print.as_str()),
            ("compared", "yes"),
        ]
    };
    assert_eq!(viewer.post(&approve, &form(&token)).status, 403);

    let mut admin = signed_in(&server, "blackbeard", "admin");
    let theirs = token.clone();
    let token = admin.token();
    // Forged by another website, in every way that it could try.
    let here = format!("https://localhost:{}", server.web);
    for origin in [
        None,
        Some("null"),
        Some("https://evil.example"),
        Some("https://localhost"),
    ] {
        assert_eq!(admin.post_from(origin, &approve, &form(&token)).status, 403);
    }
    for token in ["", "x", &theirs] {
        assert_eq!(
            admin.post_from(Some(&here), &approve, &form(token)).status,
            403
        );
    }
    assert_eq!(
        admin.post(&approve, &form(&token)[1..]).status,
        403,
        "no token"
    );
    assert_eq!(admin.get(&approve).status, 405, "a link does nothing");
    assert_eq!(
        admin.post(&approve, &form(&token)[..2]).status,
        400,
        "not compared"
    );
    // Another host than the one on the page.
    let other = format!("/waiting/{second}/approve");
    assert_eq!(admin.post(&other, &form(&token)).status, 409);
    let huge = "x".repeat(20_000);
    assert_eq!(
        admin
            .post(&approve, &[("token", &token), ("x", &huge)])
            .status,
        413
    );
    assert!(server.hosts().iter().all(|h| h["state"] == "waiting"));

    assert_eq!(admin.post(&approve, &form(&token)).to, "/waiting");
    assert_eq!(admin.post(&approve, &form(&token)).status, 409, "twice");
    let refuse = [("token", token.as_str()), ("fingerprint", &second_print)];
    assert_eq!(
        admin
            .post(&format!("/waiting/{second}/refuse"), &refuse)
            .status,
        303
    );
    let states: Vec<Value> = server.hosts().iter().map(|h| h["state"].clone()).collect();
    assert_eq!(states, ["refused", "managed"]);
    let log = admin.get("/audit").text;
    assert!(
        log.contains("approve host web1") && log.contains("web, from 127.0.0.1"),
        "{log}"
    );
    let said = server.run(&["audit"]).ok();
    assert!(
        said.contains("blackbeard, web, from 127.0.0.1: approve host web1"),
        "{said}"
    );
}

#[test]
fn html_from_a_host_stays_text() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let evil = "\"'><script>alert(1)</script><img src=x onerror=alert(1)>\u{202e}";
    let mut bad = report("6e0c1f0e-0000-4000-8000-000000000001");
    for key in ["caravel_version", "manifest", "error"] {
        bad[key] = json!(evil);
    }
    bad["status"] = json!("failed");
    bad["resources"] = json!([
        {"type": evil, "name": evil, "status": evil}, {"type": 1}, 7, null, {"name": {"a": evil}},
    ]);
    bad["facts"] = json!({
        "os": {"name": evil, "version": evil}, evil: {evil: [evil, {evil: evil}]}, "x": evil, "n": null,
    });
    assert_eq!(
        Client::of(&server, &host).status("reports", &pack(&bad)),
        204
    );
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let q = "/?q=%22%3E%3Cscript%3Ealert(1)%3C/script%3E&show=%22%3E%3Cscript%3E";
    for path in [
        "/",
        "/hosts/web1",
        "/changes",
        "/waiting",
        "/audit",
        q,
        "/hosts/%3Cscript%3E",
    ] {
        let page = blackbeard.get(path);
        for wrong in ["<script", "<img src=x", "\u{202e}"] {
            assert!(!page.text.contains(wrong), "{path}: {}", page.text);
        }
    }
    let page = blackbeard.get("/hosts/web1").text;
    assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    // More facts than fit on a page.
    let mut many = report("6e0c1f0e-0000-4000-8000-000000000002");
    let facts: serde_json::Map<_, _> = (0..50_000).map(|n| (n.to_string(), json!(n))).collect();
    many["facts"] = json!({"many": facts, "os": {}});
    assert_eq!(
        Client::of(&server, &host).status("reports", &pack(&many)),
        204
    );
    let page = blackbeard.get("/hosts/web1").text;
    assert!(
        page.len() < 1_000_000 && page.contains("more facts than"),
        "{}",
        page.len()
    );
}

#[test]
fn guessing_passwords_is_slowed_down() {
    let server = Server::new();
    signed_in(&server, "blackbeard", "admin");
    let mut guesser = Browser::new(&server);
    let answers: Vec<u16> = (0..12)
        .map(|_| guesser.sign_in("blackbeard", "wrong"))
        .collect();
    assert_eq!(
        answers.iter().filter(|a| **a == 429).count(),
        3,
        "{answers:?}"
    );
    assert_eq!(
        guesser.sign_in("blackbeard", PASSWORD),
        429,
        "also with the right one"
    );
}

/// The status of the answer to someone at another address of this machine, or `None` without an answer.
fn from_address(address: &str, args: &[&str]) -> Option<u16> {
    let mut curl = Command::new("curl");
    curl.args([
        "--silent",
        "--insecure",
        "--max-time",
        "20",
        "--noproxy",
        "*",
    ])
    .args(["--output", "/dev/null", "--write-out", "%{http_code}"])
    .args(["--interface", address])
    .args(args);
    let status = String::from_utf8(curl.output().unwrap().stdout).unwrap();
    status.parse().ok().filter(|status| *status != 0)
}

/// Many addresses together get no more than 60 tries for one name, and others can still sign in.
#[test]
fn guessing_one_password_from_many_addresses_is_slowed_down() {
    let server = Server::new();
    signed_in(&server, "blackbeard", "admin");
    signed_in(&server, "calico", "admin");
    let origin = format!("https://localhost:{}", server.web);
    let sign_in = |from: u32, name: &str, password: &str| {
        let answer = from_address(
            &format!("127.0.1.{from}"),
            &[
                "--header",
                &format!("origin: {origin}"),
                "--data-urlencode",
                &format!("name={name}"),
                "--data-urlencode",
                &format!("password={password}"),
                &format!("{origin}/sign-in"),
            ],
        );
        answer.unwrap()
    };
    let began = Instant::now();
    // No address gets to its own limit of 10.
    let mut slowed = None;
    for n in 0..70 {
        if sign_in(1 + n % 10, "blackbeard", "wrong") == 429 {
            slowed = Some(n);
            break;
        }
    }
    let slowed = slowed.expect("nothing slows it down");
    assert!(slowed <= 60, "only after {slowed}");
    assert!(slowed >= 55, "after {slowed} already");
    assert_eq!(
        sign_in(99, "blackbeard", PASSWORD),
        429,
        "from a new address too"
    );
    assert_eq!(sign_in(99, "calico", PASSWORD), 303);
    assert!(
        began.elapsed() < Duration::from_secs(55),
        "the minute was over"
    );
}

/// One address cannot take all connections, nor those of hosts, and gets its places back.
#[test]
fn connections_are_limited() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let known = Client::of(&server, &host);
    assert_eq!(known.status("hello", b""), 204);

    for (port, most) in [(server.port, 100), (server.web, 50)] {
        let address = format!("https://127.0.0.1:{port}/");
        // They say nothing, and have 20 seconds for that.
        let idle: Vec<_> = (0..most + 20)
            .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
            .collect();
        wait_for("the limit", || {
            from_address("127.0.0.1", &[&address]).is_none()
        });
        assert!(from_address("127.0.0.2", &[&address]).is_some(), "{port}");
        assert_eq!(known.status("hello", b""), 204, "a host that is connected");
        drop(idle);
        wait_for("a place", || {
            from_address("127.0.0.1", &[&address]).is_some()
        });
    }

    // A host has 8. Each client keeps its connection.
    let more: Vec<_> = (0..7).map(|_| Client::of(&server, &host)).collect();
    assert!(more.iter().all(|client| client.status("hello", b"") == 204));
    let ninth = Client::of(&server, &host);
    assert!(ninth.post("hello", b"").is_err());
    drop(more);
    wait_for("a place", || {
        Client::of(&server, &host).post("hello", b"").is_ok()
    });
}

/// Nothing older than TLS 1.3, for hosts and for browsers.
#[test]
fn older_versions_of_tls_are_refused() {
    let server = Server::new();
    for port in [server.port, server.web] {
        let speaks = |version: &str| {
            let address = format!("127.0.0.1:{port}");
            let mut openssl = Command::new("openssl");
            openssl.args(["s_client", "-connect", &address, version]);
            let said = openssl.stdin(Stdio::null()).output().unwrap();
            let said = String::from_utf8_lossy(&said.stdout).into_owned();
            assert!(said.contains("CONNECTED"), "{said}");
            said.contains("BEGIN CERTIFICATE")
        };
        assert!(speaks("-tls1_3") && !speaks("-tls1_2"), "port {port}");
    }
}

/// A server that knows a thousand hosts, each with some runs.
fn a_fleet() -> Server {
    use caravel_server::db::{Db, NewRun, Request, Run};
    let server = Server::stopped(free_port());
    let db = Db::open(&server.path("data/server.db"), false).unwrap();
    let facts = json!({"network": {"hostname": "x"}, "os": {"name": "Debian", "version": "13"},
        "packages": vec!["some-package 1.2.3"; 300]});
    for n in 0..1000 {
        let (name, key) = (format!("node{n:04}"), format!("{n:064x}"));
        db.ask(&Request {
            name: &name,
            key: &key,
            address: "10.0.0.1",
            trusted: true,
        })
        .unwrap();
        let number = db.named(&name).unwrap()[0].number;
        for r in 0..5 {
            let changed = r == 4 && n % 10 == 0;
            let run = json!({"run_id": r.to_string(), "finished_at": "2026-12-27T10:00:00Z",
                "duration_ms": 5, "mode": "apply", "status": if changed { "changed" } else { "unchanged" },
                "summary": report("")["summary"]});
            db.store(
                number,
                &NewRun {
                    run: Run {
                        run_id: r.to_string(),
                        finished_at: time::OffsetDateTime::now_utc(),
                        duration_ms: 5,
                        mode: serde_json::from_value(run["mode"].clone()).unwrap(),
                        status: serde_json::from_value(run["status"].clone()).unwrap(),
                        manifest: None,
                        error: None,
                        summary: serde_json::from_value(run["summary"].clone()).unwrap(),
                        resources: None,
                    },
                    resources: Some(
                        "[{\"type\":\"File\",\"name\":\"/a\",\"status\":\"changed\"}]".into(),
                    ),
                    facts: Some(facts.to_string()),
                    version: "1".into(),
                    system: Some("Debian 13".into()),
                    packages: caravel_server::packages::Sent::Unknown,
                },
            )
            .unwrap();
        }
    }
    server
}

#[test]
fn a_thousand_hosts_are_fast() {
    let mut server = a_fleet();
    server.start();
    let mut blackbeard = signed_in(&server, "blackbeard", "viewer");
    for path in [
        "/",
        "/?page=10",
        "/?q=node0500",
        "/changes",
        "/hosts/node0001",
    ] {
        blackbeard.get(path);
        let start = Instant::now();
        let page = blackbeard.get(path);
        let took = start.elapsed();
        assert_eq!(page.status, 200);
        println!("{path}: {took:?}, {} bytes", page.text.len());
        // Much more than it takes, as tests share the machine.
        assert!(took < Duration::from_secs(2), "{path} took {took:?}");
    }
    let page = blackbeard.get("/?page=10").text;
    assert!(page.contains("Page 10 of 10") && page.contains("node0999"));
    let page = blackbeard.get("/?q=node0500").text;
    assert_eq!(page.matches("<tr>").count(), 2);
}

// --- access tokens ---------------------------------------------------------

/// The account `blackbeard`, which the tokens belong to. It can be there already.
fn account(server: &Server) {
    server.run(&["admins", "add", "blackbeard"]);
}

/// A project with a mistake for one host, and the token for its CI.
fn a_project(server: &Server) -> Host {
    account(server);
    let laptop = Host::new();
    let token = server
        .command(&["tokens", "add", "ci", "--user", "blackbeard", "--facts"])
        .output()
        .unwrap();
    assert!(token.status.success());
    let token = String::from_utf8(token.stdout).unwrap();
    assert!(token.starts_with("cvlt1-") && token.lines().count() == 1);
    fs::write(laptop.path("token"), token).unwrap();
    fs::set_permissions(laptop.path("token"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(laptop.path("Caravel.toml"), "").unwrap();
    laptop
}

impl Host {
    fn validate(&self, server: &Server, more: &[&str]) -> Ran {
        let port = server.port.to_string();
        let args = [
            "validate",
            "--server",
            "localhost",
            "--port",
            &port,
            "--token-file",
            "token",
        ];
        // It has no settings of a machine, and needs none.
        self.run(&[&args, more].concat())
    }
}

#[test]
fn code_is_checked_for_the_hosts_of_the_server() {
    let server = Server::new();
    let names = ["web1", "web2", "db1", "new1"];
    let hosts: Vec<Host> = names.iter().map(|_| Host::new()).collect();
    for (n, (name, host)) in names.iter().zip(&hosts).enumerate() {
        host.enroll(&server, name).ok();
        if *name == "new1" {
            continue;
        }
        let mut report = report(&format!("6e0c1f0e-0000-4000-8000-00000000000{n}"));
        report["facts"]["network"] = json!({"hostname": name});
        assert_eq!(
            Client::of(&server, host).status("reports", &pack(&report)),
            204
        );
    }
    let laptop = a_project(&server);
    let good = "print(facts.os.name)";
    fs::write(laptop.path("init.cvl"), good).unwrap();
    let said = laptop.validate(&server, &[]).ok();
    assert!(said.contains("3 hosts are valid in "), "{said}");
    assert!(
        said.contains("left out, as ") && said.contains("no facts of them yet: new1\n"),
        "{said}"
    );
    // One host whose facts make no sense is a mistake, and does not keep the others from being checked.
    let mut strange = report("6e0c1f0e-0000-4000-8000-000000000009");
    strange["facts"]["network"] = json!({"hostname": 7});
    let send = |report: &Value| Client::of(&server, &hosts[2]).status("reports", &pack(report));
    assert_eq!(send(&strange), 204);
    let ran = laptop.validate(&server, &[]);
    assert!(
        ran.output.contains("failed: 1 of 3 hosts, 1 error in "),
        "{}",
        ran.output
    );
    ran.fails_with("error: db1: its facts cannot be used: ");
    strange["run_id"] = json!("6e0c1f0e-0000-4000-8000-00000000000a");
    strange["facts"]["network"] = json!({"hostname": "db1"});
    assert_eq!(send(&strange), 204);
    let said = laptop.validate(&server, &["--hosts", "WEB*"]).ok();
    assert!(
        said.contains(" for 2 hosts of localhost:") && !said.contains("db1"),
        "{said}"
    );
    let bad =
        "if facts.network.hostname:find(\"^web\") then\n  caravel.core.File{ pth = \"/a\" }\nend";
    fs::write(laptop.path("init.cvl"), bad).unwrap();
    let ran = laptop.validate(&server, &[]);
    assert_eq!(
        ran.output.matches("pth").count(),
        1,
        "grouped: {}",
        ran.output
    );
    ran.fails_with("web1, web2: ");
    laptop.validate(&server, &["--hosts", "db1"]).ok();
    laptop
        .validate(&server, &["--hosts", "db1,wbe*"])
        .fails_with("has no host \"wbe*\"");
    // By the server of the project, and one that is named counts more.
    let config = |port: u16| {
        let text = format!("[server]\nhost = \"localhost\"\nport = {port}\n");
        fs::write(laptop.path("Caravel.toml"), text).unwrap();
    };
    config(server.port);
    let said = laptop.run(&["validate", "--token-file", "token", "--hosts", "db1"]);
    assert!(said.ok().ends_with("db1 is valid\n"));
    config(1);
    laptop.validate(&server, &["--hosts", "db1"]).ok();
    // Without the server, nothing is called valid.
    laptop
        .run(&["validate", "--token-file", "token"])
        .fails_with("localhost:1");
    laptop.run(&["lint"]).ok();
    fs::write(laptop.path("Caravel.toml"), "").unwrap();
    let list = server.run(&["tokens"]).ok();
    assert!(
        list.contains("ci") && list.contains("read facts") && !list.contains("cvlt1"),
        "{list}"
    );
    server
        .run(&["tokens", "add", "ci", "--user", "blackbeard", "--facts"])
        .fails_with("already");
    server
        .run(&["tokens", "add", "other", "--user", "blackbeard"])
        .fails_with("--facts");
    let ci = fs::read(laptop.path("token")).unwrap();
    // Only the facts of some hosts.
    let some = server.command(&[
        "tokens",
        "add",
        "some",
        "--user",
        "blackbeard",
        "--facts=db*,x",
    ]);
    fs::write(laptop.path("token"), { some }.output().unwrap().stdout).unwrap();
    let said = laptop.validate(&server, &[]).ok();
    assert!(
        said.contains("db1 is valid") && !said.contains("web1"),
        "{said}"
    );
    laptop
        .validate(&server, &["--hosts", "web1"])
        .fails_with("has no host \"web1\"");
    // Another right is not this one.
    let modules = server.command(&[
        "tokens",
        "add",
        "modules",
        "--user",
        "blackbeard",
        "--publish",
        "web",
    ]);
    fs::write(laptop.path("token"), { modules }.output().unwrap().stdout).unwrap();
    laptop
        .validate(&server, &[])
        .fails_with("may not read facts");
    let list = server.run(&["tokens"]).ok();
    assert!(
        list.contains("read facts (db*, x)") && list.contains("publish modules (web)"),
        "{list}"
    );

    // It works for as long as it should, and no longer.
    fs::write(laptop.path("token"), ci).unwrap();
    server
        .run(&["tokens", "remove", "ci", "--user", "blackbeard"])
        .ok();
    laptop.validate(&server, &[]).fails_with("does not work");
    let short = server
        .command(&[
            "tokens",
            "add",
            "short",
            "--user",
            "blackbeard",
            "--facts",
            "--for",
            "1s",
        ])
        .output();
    fs::write(laptop.path("token"), short.unwrap().stdout).unwrap();
    sleep(Duration::from_millis(2100));
    laptop.validate(&server, &[]).fails_with("does not work");
    let log = server.run(&["audit"]).ok();
    assert!(
        log.contains("add token blackbeard/ci") && log.contains("remove token blackbeard/ci"),
        "{log}"
    );
}

/// Sends its body a moment after the header, as over a slow line.
struct Late(std::io::Cursor<Vec<u8>>);

impl std::io::Read for Late {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        std::thread::sleep(Duration::from_millis(20));
        self.0.read(into)
    }
}

#[test]
fn whoever_is_refused_learns_why_while_still_sending() {
    let server = Server::new();
    let stranger = Client::new(&server, None);
    for size in [12, 12, 300_000] {
        let mut body = Late(std::io::Cursor::new(vec![b'x'; size]));
        let request = (stranger.0).post(format!("https://localhost:{}/v1/facts", stranger.1));
        let answer = request.send(ureq::SendBody::from_reader(&mut body));
        let mut answer = answer.unwrap_or_else(|e| panic!("{size}: {e}"));
        assert_eq!(answer.status().as_u16(), 401);
        let text = answer.body_mut().read_to_string().unwrap();
        assert!(text.contains("access token"), "{text}");
    }
}

#[test]
fn facts_are_only_for_those_with_a_token() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let laptop = a_project(&server);
    let token = fs::read_to_string(laptop.path("token")).unwrap();
    let secret = token.trim().rsplit('-').next().unwrap();
    let ask = |client: &Client, authorization: &str| {
        let mut request = (client.0).post(format!("https://localhost:{}/v1/facts", client.1));
        if !authorization.is_empty() {
            request = request.header("authorization", authorization);
        }
        let mut answer = request.send(&b"{\"hosts\":[]}"[..]).unwrap();
        (
            answer.status().as_u16(),
            String::from_utf8_lossy(&answer.body_mut().read_to_vec().unwrap()).into_owned(),
        )
    };
    let bearer = format!("Bearer {secret}");
    let (of_host, stranger) = (Client::of(&server, &host), Client::new(&server, None));
    // A host does not get the facts of others, not even with a token that it found.
    for authorization in ["", &bearer] {
        let (status, text) = ask(&of_host, authorization);
        assert!(status == 403 && !text.contains("web1"), "{status} {text}");
    }
    assert_eq!(ask(&stranger, &bearer).0, 200);
    // Every request is in the Logbook, wherever it says that the answer should begin.
    let noted = || server.run(&["audit"]).ok().matches("read facts").count();
    let before = noted();
    for after in ["\"\"", "\"!\"", "null"] {
        let url = format!("https://localhost:{}/v1/facts", server.port);
        let request = stranger.0.post(url).header("authorization", &bearer);
        let body = format!("{{\"hosts\":[],\"after\":{after}}}");
        assert_eq!(request.send(body.as_bytes()).unwrap().status(), 200);
    }
    assert_eq!(noted(), before + 3);
    // A token is good for nothing else.
    for path in ["reports", "hello", "renew"] {
        let request = stranger
            .0
            .post(format!("https://localhost:{}/v1/{path}", server.port));
        let answer = request
            .header("authorization", &bearer)
            .send(&b""[..])
            .unwrap();
        assert_eq!(answer.status().as_u16(), 401);
    }
    let mut browser = Browser::new(&server);
    browser.cookie = Some(format!("__Host-caravel={secret}"));
    assert_eq!(browser.get("/").to, "/sign-in");

    // The token is not sent to another server, not even if that has the same name.
    let other = Server::new();
    laptop
        .validate(&other, &[])
        .fails_with("not the server that the access token is for");
    // The secret is in no file of the server.
    let files = ["data/server.db", "data/server.db-wal", "log"];
    let all: Vec<u8> = files
        .iter()
        .flat_map(|f| fs::read(server.path(f)).unwrap_or_default())
        .collect();
    assert!(!String::from_utf8_lossy(&all).contains(secret));

    let wrong = format!("Bearer {}", "0".repeat(64));
    for authorization in ["", "Bearer x", secret, &wrong] {
        assert_eq!(ask(&stranger, authorization).0, 401);
    }
    let answers: Vec<u16> = (0..20).map(|_| ask(&stranger, &wrong).0).collect();
    assert_eq!(
        answers.iter().filter(|a| **a == 429).count(),
        4,
        "{answers:?}"
    );
}

#[test]
fn a_thousand_hosts_are_checked() {
    let mut server = a_fleet();
    server.start();
    let laptop = a_project(&server);
    fs::write(
        laptop.path("init.cvl"),
        "caravel.core.File{ path = \"/a\", content = facts.os.name }",
    )
    .unwrap();
    let start = Instant::now();
    let said = laptop.validate(&server, &[]).ok();
    println!("validate: {:?}", start.elapsed());
    assert!(
        said.contains("1000 hosts are valid in ") && !said.contains("node0000"),
        "{said}"
    );
    // Several answers, as they are 7 MB in all.
    assert!(server.log().matches("ci read the facts of").count() > 1);
}
