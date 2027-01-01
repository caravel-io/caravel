//! The connection that hosts keep open.

use std::io::ErrorKind;
use std::net::Shutdown;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, Mutex};

use caravel_protocol::messages::{MOST_FOR_MESSAGE, closed};
use rustls::pki_types::{PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use tungstenite::{Error, Message, WebSocket};

use super::*;

/// Speaks to a server without `caravel`.
pub struct Line(pub WebSocket<StreamOwned<ClientConnection, TcpStream>>);

impl Line {
    fn open(port: u16, ca: &str, identity: Option<(&str, &str)>) -> Result<Self, Error> {
        let der = |pem: &str| CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(der(ca)).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_root_certificates(roots);
        let config = match identity {
            Some((certificate, key)) => {
                let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap();
                config
                    .with_client_auth_cert(vec![der(certificate)], key)
                    .unwrap()
            }
            None => config.with_no_client_auth(),
        };
        let name = ServerName::try_from("localhost").unwrap();
        let tls = ClientConnection::new(Arc::new(config), name).unwrap();
        let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let address = format!("wss://localhost:{port}/v1/connect");
        match tungstenite::client(address, StreamOwned::new(tls, tcp)) {
            Ok((socket, _)) => Ok(Self(socket)),
            Err(tungstenite::HandshakeError::Failure(e)) => Err(e),
            Err(e) => panic!("{e}"),
        }
    }

    pub fn of(server: &Server, identity: &Value) -> Result<Self, Error> {
        let text = |key: &str| identity[key].as_str().unwrap();
        let ours = Some((text("certificate"), text("key")));
        Self::open(server.port, text("ca"), ours)
    }

    /// Read until the server ends it, and return its reason. `None` if it just breaks.
    pub fn ending(&mut self) -> Option<u16> {
        let mut code = None;
        loop {
            match self.0.read() {
                Ok(Message::Close(frame)) => code = frame.map(|frame| frame.code.into()),
                Ok(_) => {}
                Err(Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock) => {
                    panic!("it is still open")
                }
                Err(_) => return code,
            }
        }
    }
}

fn status_of(refused: Result<Line, Error>) -> u16 {
    match refused.err().expect("it was let in") {
        Error::Http(answer) => answer.status().as_u16(),
        e => panic!("{e}"),
    }
}

pub fn is_online(server: &Server) -> bool {
    server.hosts()[0]["online"] == true
}

#[test]
fn everyone_sees_who_is_online() {
    let (mut server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    assert_eq!(server.hosts()[0]["online"], false);
    let agent = host.start();
    wait_for("the host", || is_online(&server));
    assert_eq!(server.show("web1")["online"], true);
    server.run(&["hosts"]).says("  online\n");
    server
        .run(&["hosts", "show", "web1"])
        .says("last seen    online");
    // The first run can end at any moment, and its report then waits for a bit.
    wait_for("the status", || {
        let status = host.run(&["agent", "status"]).ok();
        status.contains("server: localhost, connected, as web1\n")
    });

    let mut blackbeard = signed_in(&server, "blackbeard", "viewer");
    let page = blackbeard.get("/").text;
    assert!(
        page.contains("<b>1</b> online")
            && page.contains("<b>0</b> offline")
            && page.contains("<td>online</td>")
    );
    assert!(
        blackbeard
            .get("/hosts/web1")
            .text
            .contains("<dd>online</dd>")
    );
    assert!(blackbeard.get("/?show=online").text.contains("web1"));

    drop(agent);
    wait_for("the end", || !is_online(&server));
    let list = server.run(&["hosts"]).ok();
    assert!(!list.contains("online") && list.contains(" ago"), "{list}");
    let page = blackbeard.get("/").text;
    assert!(page.contains("<b>0</b> online") && !page.contains("<td>online</td>"));
    assert!(!blackbeard.get("/?show=online").text.contains("web1"));

    // Then nobody knows, and the rest works as always.
    server.stop();
    assert_eq!(server.hosts()[0]["online"], Value::Null);
    let list = server.run(&["hosts"]).ok();
    assert!(!list.contains("online") && list.contains(" ago"), "{list}");
}

#[test]
fn only_a_host_that_has_joined_gets_an_open_connection() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let identity = host.identity();
    let ca = identity["ca"].as_str().unwrap();
    assert_eq!(status_of(Line::open(server.port, ca, None)), 401);

    // Nor does a token help, and without a certificate it is not even looked at.
    account(&server);
    let token = server
        .run(&["tokens", "add", "ci", "--user", "blackbeard", "--facts"])
        .ok();
    let token = token.split_whitespace().find(|w| w.starts_with("cvlt1-"));
    let secret = token.unwrap().rsplit('-').next().unwrap();
    let address = format!("https://localhost:{}/v1/connect", server.port);
    let stranger = Client::new(&server, None);
    let answer = stranger.0.get(&address);
    let answer = answer.header("authorization", format!("Bearer {secret}"));
    assert_eq!(answer.call().unwrap().status(), 401);

    // A request that is not for a WebSocket.
    let known = Client::of(&server, &host);
    assert_eq!(known.0.get(&address).call().unwrap().status(), 400);
    assert_eq!(known.status("connect", b""), 405);
    assert!(!is_online(&server));

    // The port of the web GUI has nothing of it.
    let web = Line::open(server.web, ca, None);
    assert!(web.is_err());

    let mut line = Line::of(&server, &identity).unwrap();
    assert!(is_online(&server));
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    let start = Instant::now();
    assert_eq!(line.ending(), Some(closed::REMOVED));
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(status_of(Line::of(&server, &identity)), 403);
}

/// The agent hears of it from the connection, and not only when it has something to send.
#[test]
fn a_host_that_is_removed_knows_it_at_once() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let _agent = host.start();
    wait_for("the host", || is_online(&server));
    wait_for("the report", || host.waiting() == 0);
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    let start = Instant::now();
    wait_for("the news", || host.status()["state"] == "removed");
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(host.status()["online"], false);
}

#[test]
fn an_unknown_message_is_ignored_and_a_flood_is_not() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let identity = host.identity();
    let mut line = Line::of(&server, &identity).unwrap();
    for message in [
        Message::text("{\"type\": \"something new\", \"host\": \"web2\"}"),
        Message::text("rubbish \u{1b}[2J"),
        Message::binary(vec![0; 1000]),
        Message::text("x".repeat(MOST_FOR_MESSAGE)),
        Message::Ping("a".into()),
    ] {
        line.0.send(message).unwrap();
    }
    // The answer to the last one, so all of them were read.
    loop {
        if let Message::Pong(data) = line.0.read().unwrap() {
            assert_eq!(data.as_ref(), b"a");
            break;
        }
    }
    assert!(is_online(&server));

    let _ = line.0.send(Message::binary(vec![0; MOST_FOR_MESSAGE + 1]));
    assert_eq!(line.ending(), None);
    wait_for("the end", || !is_online(&server));

    let mut line = Line::of(&server, &identity).unwrap();
    for _ in 0..6001 {
        let _ = line.0.write(Message::Ping("a".into()));
    }
    let _ = line.0.flush();
    assert_eq!(line.ending(), Some(closed::TOO_MUCH));
    let log = server.log();
    assert!(!log.contains("rubbish") && !log.contains("something new"));
}

#[test]
fn one_identity_has_one_connection() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let identity = host.identity();
    // A connection that broke does not answer, and nobody is told anything.
    let old = Line::of(&server, &identity).unwrap();
    old.0.get_ref().sock.shutdown(Shutdown::Write).unwrap();
    let mut first = Line::of(&server, &identity).unwrap();
    assert!(is_online(&server));
    assert!(!server.log().contains("two machines"));

    let mut second = Line::of(&server, &identity).unwrap();
    assert_eq!(first.ending(), Some(closed::REPLACED));
    wait_for("the warning", || {
        server
            .log()
            .contains("two machines use the identity of web1")
    });
    assert!(is_online(&server), "the new one stays");
    second.0.send(Message::Ping("a".into())).unwrap();

    // The agent does not fight for its place, and still sends its reports.
    let _agent = host.start();
    assert_eq!(second.ending(), Some(closed::REPLACED));
    wait_for("the agent", || host.status()["online"] == true);
    let _third = Line::of(&server, &identity).unwrap();
    wait_for("the news", || host.status()["online"] == false);
    host.run(&["agent", "status"]).says(
        "connected for reports only, as web1: another machine uses the identity of this host",
    );
    let runs = server.show("web1")["runs"].as_array().unwrap().len();
    host.run(&["agent", "once"]).ok();
    wait_for("a report", || {
        server.show("web1")["runs"].as_array().unwrap().len() > runs
    });
}

#[test]
fn a_new_certificate_ends_the_connection_with_the_old_one() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let mut old = host.identity();
    let mut line = Line::of(&server, &old).unwrap();
    old["certified_at"] = "2026-01-01T00:00:00Z".into();
    host.set_identity(&old);
    let _agent = host.start();
    let end = line.ending();
    assert!(
        matches!(end, Some(closed::REMOVED | closed::REPLACED)),
        "{end:?}"
    );
    wait_for("a new key", || host.identity()["key"] != old["key"]);
    wait_for("the agent", || host.status()["online"] == true);
    assert!(is_online(&server));
    // The first use of the new key.
    wait_for("the end of the old key", || {
        Line::of(&server, &old).is_err()
    });
    assert!(is_online(&server));
}

#[test]
fn hosts_come_back_after_a_restart_of_the_server() {
    let (mut server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let _agent = host.start();
    wait_for("the host", || is_online(&server));
    server.stop();
    server.start();
    wait_for("the host again", || is_online(&server));
    server.stop();
    wait_for("the news", || host.status()["state"] == "unreachable");
    assert_eq!(host.status()["online"], false);
    server.start();
    wait_for("the host once more", || is_online(&server));
}

/// Passes on what it gets, and ends every connection after a while.
fn impatient(to: u16) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    std::thread::spawn(move || {
        for from in listener.incoming() {
            let from = from.unwrap();
            let Ok(to) = TcpStream::connect(("127.0.0.1", to)) else {
                continue;
            };
            counted.fetch_add(1, Ordering::Relaxed);
            for (mut a, mut b) in [
                (from.try_clone().unwrap(), to.try_clone().unwrap()),
                (to.try_clone().unwrap(), from.try_clone().unwrap()),
            ] {
                std::thread::spawn(move || std::io::copy(&mut a, &mut b));
            }
            std::thread::spawn(move || {
                sleep(Duration::from_secs(1));
                let _ = from.shutdown(Shutdown::Both);
                let _ = to.shutdown(Shutdown::Both);
            });
        }
    });
    (port, count)
}

/// Passes on what it gets. When the flag is set, it ends all connections and refuses the next one.
fn faltering(to: u16) -> (u16, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let falter = Arc::new(AtomicBool::new(false));
    let open = Arc::new(Mutex::new(Vec::<TcpStream>::new()));
    let (flag, all) = (falter.clone(), open.clone());
    std::thread::spawn(move || {
        loop {
            if flag.load(Ordering::Relaxed) {
                for one in all.lock().unwrap().drain(..) {
                    let _ = one.shutdown(Shutdown::Both);
                }
            }
            sleep(Duration::from_millis(20));
        }
    });
    let flag = falter.clone();
    std::thread::spawn(move || {
        for from in listener.incoming() {
            let from = from.unwrap();
            if flag.swap(false, Ordering::Relaxed) {
                continue;
            }
            let to = TcpStream::connect(("127.0.0.1", to)).unwrap();
            for (mut a, mut b) in [
                (from.try_clone().unwrap(), to.try_clone().unwrap()),
                (to.try_clone().unwrap(), from.try_clone().unwrap()),
            ] {
                std::thread::spawn(move || std::io::copy(&mut a, &mut b));
            }
            open.lock().unwrap().extend([from, to]);
        }
    });
    (port, falter)
}

/// The server starts again at the moment when the host is back: the connection fails, and what comes right after it works.
#[test]
fn a_connection_that_fails_once_is_soon_tried_again() {
    // Now and then it is another request that fails, which is not what this is about.
    assert!((0..5).any(|_| comes_back_after_a_failure()));
}

/// Whether it was the open connection that failed. The host is back soon either way.
fn comes_back_after_a_failure() -> bool {
    let (server, host) = (Server::new(), Host::new());
    let (port, falter) = faltering(server.port);
    let (port, psk) = (port.to_string(), server.psk());
    host.run(&[
        "agent",
        "enroll",
        "localhost",
        "--port",
        &port,
        "--name",
        "web1",
        "--psk-file",
        psk.to_str().unwrap(),
    ])
    .ok();
    let _agent = host.start();
    wait_for("the host", || is_online(&server));
    // It would be the next request otherwise.
    wait_for("its report", || {
        host.waiting() == 0 && !server.show("web1")["runs"].as_array().unwrap().is_empty()
    });
    falter.store(true, Ordering::Relaxed);
    let mut failed = String::new();
    wait_for("a failure", || {
        let status = host.status();
        failed = status["state"].as_str().unwrap().into();
        !falter.load(Ordering::Relaxed) && !status["error"].is_null()
    });
    wait_for("the host again", || is_online(&server));
    failed == "connected"
}

/// Such as a firewall that does not like long connections.
#[test]
fn reports_arrive_where_no_connection_can_stay_open() {
    let (server, host) = (Server::new(), Host::new());
    let (port, count) = impatient(server.port);
    let psk = server.psk();
    let (port, psk) = (port.to_string(), psk.to_str().unwrap());
    host.run(&[
        "agent",
        "enroll",
        "localhost",
        "--port",
        &port,
        "--name",
        "web1",
        "--psk-file",
        psk,
    ])
    .ok();
    let _agent = host.start();
    let start = Instant::now();
    while host.status()["error"] != "the open connection breaks again and again" {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{}",
            host.status()
        );
        sleep(Duration::from_millis(200));
    }
    let status = host.status();
    assert_eq!(
        (&status["state"], &status["online"]),
        (&json!("connected"), &json!(false))
    );
    let before = count.load(Ordering::Relaxed);
    assert!(before < 20, "{before} connections");
    let runs = server.show("web1")["runs"].as_array().unwrap().len();
    host.run(&["agent", "once"]).ok();
    wait_for("a report", || {
        server.show("web1")["runs"].as_array().unwrap().len() > runs
    });
}

/// Nobody but the user of the server and root gets an answer, and nothing else can be asked.
#[test]
fn the_socket_of_the_service_is_closed_to_others() {
    use std::os::unix::net::UnixStream;
    let server = Server::new();
    let path = server.path("data/service.sock");
    // The server makes it a moment after its ports are open.
    wait_for("the socket, for its owner only", || {
        fs::metadata(&path).is_ok_and(|m| m.permissions().mode() & 0o777 == 0o600)
    });
    let ask = |what: &[u8]| {
        let mut stream = UnixStream::connect(&path).unwrap();
        let _ = stream.write_all(what);
        let _ = stream.shutdown(Shutdown::Write);
        let mut answer = vec![];
        let _ = stream.read_to_end(&mut answer);
        String::from_utf8(answer).unwrap()
    };
    assert_eq!(ask(b"online"), "[]");
    for wrong in [&b""[..], b"offline", b"online\n", &[b'x'; 100_000]] {
        assert_eq!(ask(wrong), "");
    }
    // Some that never ask do not keep others out for long.
    let idle: Vec<_> = (0..16)
        .map(|_| UnixStream::connect(&path).unwrap())
        .collect();
    assert_eq!(ask(b"online"), "[]");
    drop(idle);
}

/// What thousands of hosts cost. `cargo test -p caravel-server --test e2e -- --ignored --nocapture thousands`,
/// with `HOSTS` for another number.
#[test]
#[ignore = "only measures"]
fn thousands_of_hosts_are_online() {
    use caravel_server::ca::{Ca, Request as Signing};
    use caravel_server::db::{Answer, Db, Request};
    let many = std::env::var("HOSTS").map_or(5000, |n| n.parse().unwrap());
    let mut server = Server::stopped(free_port());
    let db = Db::open(&server.path("data/server.db"), false).unwrap();
    let ca = Ca::read(&server.path("data")).unwrap();
    let pem = fs::read_to_string(server.path("data/ca.pem")).unwrap();
    let hosts: Vec<(String, String)> = (0..many)
        .map(|n| {
            let key = new_key().unwrap();
            let request = CertificateParams::default()
                .serialize_request(&key)
                .unwrap();
            let request = Signing::read(&request.pem().unwrap()).unwrap();
            let answer = db.ask(&Request {
                name: &format!("node{n:05}"),
                key: &request.key_hash(),
                address: "10.0.0.1",
                trusted: true,
            });
            let Answer::Joined { id, .. } = answer.unwrap() else {
                panic!("it did not join");
            };
            (ca.sign_host(&request, &id).unwrap(), key.serialize_pem())
        })
        .collect();
    drop(db);
    let memory = |server: &Server| -> u64 {
        let id = server.running.as_ref().unwrap().0.id();
        let status = fs::read_to_string(format!("/proc/{id}/status")).unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    let online = |server: &Server| {
        let hosts = server.hosts();
        hosts.iter().filter(|h| h["online"] == true).count()
    };
    let connect = |server: &Server| -> Vec<Line> {
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..90)
                .map(|_| {
                    scope.spawn(|| {
                        let mut lines = vec![];
                        while let Some((certificate, key)) =
                            hosts.get(next.fetch_add(1, Ordering::Relaxed))
                        {
                            let ours = Some((certificate.as_str(), key.as_str()));
                            lines.push(Line::open(server.port, &pem, ours).unwrap());
                        }
                        lines
                    })
                })
                .collect();
            threads
                .into_iter()
                .flat_map(|t| t.join().unwrap())
                .collect()
        })
    };
    server.start();
    let empty = memory(&server);
    for round in ["first", "after a restart"] {
        let start = Instant::now();
        let lines = connect(&server);
        let took = start.elapsed();
        assert_eq!(online(&server), many);
        let used = memory(&server) - empty;
        println!(
            "{round}: {many} hosts online in {took:.1?}; {} MB, {:.1} KB each",
            used / 1024,
            used as f64 / many as f64
        );
        let start = Instant::now();
        server.hosts();
        println!("`hosts` took {:.1?}", start.elapsed());
        sleep(Duration::from_secs(35));
        println!(
            "after a ping to each: {} MB",
            (memory(&server) - empty) / 1024
        );
        server.stop();
        drop(lines);
        server.start();
    }
}
