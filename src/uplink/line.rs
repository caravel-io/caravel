//! The connection that a host keeps open, a WebSocket. The server asks over it whether the host is still there, which `tungstenite`
//! answers by itself, and sends commands.
//!
//! It has a thread of its own, as reading waits. All else that has to do with the server goes on without it.

use std::io::ErrorKind;
use std::net::{Shutdown, TcpStream, ToSocketAddrs as _};
use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use caravel_protocol::commands::{FromHost, MOST_FOR_ORDER};
use caravel_protocol::messages::{MOST_FOR_MESSAGE, Problem, SILENCE, closed};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use tungstenite::handshake::HandshakeError;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error, Message, WebSocket};

use super::client::{Failure, der, explain_tls};
use super::commands::{Commands, TICK};
use super::identity::Identity;
use crate::config::Server;
use crate::output;

type Socket = WebSocket<StreamOwned<ClientConnection, TcpStream>>;

/// For each step until it is open.
const PATIENCE: Duration = Duration::from_secs(20);

/// Why the connection ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    /// It broke, or the server ended it for a reason that does not matter here.
    Gone,
    /// The server says that it does not know this host.
    Removed,
    /// Another machine shows the identity of this host.
    Replaced,
}

/// An open connection, until it is dropped.
pub struct Line {
    tcp: TcpStream,
    reader: Option<JoinHandle<End>>,
    opened: Instant,
}

impl Line {
    /// `state` is the folder with what Caravel remembers.
    pub fn open(server: &Server, identity: &Identity, state: &Path) -> Result<Self, Failure> {
        Self::open_for(server, identity, state, SILENCE)
    }

    fn open_for(
        server: &Server,
        identity: &Identity,
        state: &Path,
        silence: Duration,
    ) -> Result<Self, Failure> {
        let tcp = connect(server)?;
        let limit = |time| -> Result<()> {
            tcp.set_read_timeout(Some(time))?;
            Ok(tcp.set_write_timeout(Some(PATIENCE))?)
        };
        limit(PATIENCE)?;
        let _ = tcp.set_nodelay(true);
        let name = ServerName::try_from(server.host.clone()).context("reading `host`")?;
        let tls = ClientConnection::new(Arc::new(trust(identity)?), name)
            .context("preparing the connection")?;
        let own = tcp.try_clone().context("preparing the connection")?;
        let socket = shake_hands(server, StreamOwned::new(tls, own))?;
        let commands = Commands::new(state);
        let reader = thread::Builder::new()
            .name("line".into())
            .spawn(move || read(socket, commands, silence))
            .context("starting a thread")?;
        Ok(Self {
            tcp,
            reader: Some(reader),
            opened: Instant::now(),
        })
    }

    pub fn is_open(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| !r.is_finished())
    }

    /// How long it has been there.
    pub fn age(&self) -> Duration {
        self.opened.elapsed()
    }

    /// End it, if it is still open, and say why it ended.
    pub fn end(mut self) -> End {
        self.finish()
    }

    fn finish(&mut self) -> End {
        // The reader then finds that there is nothing more to read.
        let _ = self.tcp.shutdown(Shutdown::Both);
        let end = self.reader.take().map(JoinHandle::join);
        end.and_then(Result::ok).unwrap_or(End::Gone)
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.finish();
    }
}

fn connect(server: &Server) -> Result<TcpStream, Failure> {
    let addresses = (server.host.as_str(), server.port).to_socket_addrs();
    let addresses = addresses.map_err(|e| Failure::Unreachable(e.to_string()))?;
    let mut last = "the name has no address".to_string();
    for address in addresses {
        match TcpStream::connect_timeout(&address, Duration::from_secs(10)) {
            Ok(tcp) => return Ok(tcp),
            Err(e) => last = e.to_string(),
        }
    }
    Err(Failure::Unreachable(last))
}

/// The server has a certificate of the CA that this host knows, and gets to see that of this host.
fn trust(identity: &Identity) -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let ca = der(&identity.ca).context("reading the server's CA")?;
    roots.add(ca.into()).context("reading the server's CA")?;
    let certificate = identity.certificate.as_deref().unwrap_or_default();
    let certificate = CertificateDer::from_pem_slice(certificate.as_bytes())
        .map_err(|e| anyhow!("reading the certificate of this host: {e}"))?;
    let key = PrivateKeyDer::from_pem_slice(identity.key.as_bytes())
        .map_err(|_| anyhow!("reading the key of this host"))?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_client_auth_cert(vec![certificate], key)?)
}

fn shake_hands(
    server: &Server,
    stream: StreamOwned<ClientConnection, TcpStream>,
) -> Result<Socket, Failure> {
    let config = WebSocketConfig::default()
        .read_buffer_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(4 * MOST_FOR_MESSAGE)
        .max_message_size(Some(MOST_FOR_ORDER))
        .max_frame_size(Some(MOST_FOR_ORDER));
    let address = format!("wss://{}/v1/connect", server.address());
    match tungstenite::client::client_with_config(address, stream, Some(config)) {
        Ok((socket, _)) => Ok(socket),
        Err(HandshakeError::Interrupted(_)) => {
            Err(Failure::Unreachable("the server does not answer".into()))
        }
        Err(HandshakeError::Failure(Error::Http(answer))) => {
            let status = answer.status().as_u16();
            let problem = answer.body().as_deref().unwrap_or_default();
            let problem = serde_json::from_slice::<Problem>(problem).map(|p| p.error);
            let problem = problem.unwrap_or_else(|_| format!("HTTP status {status}"));
            Err(Failure::Refused(status, output::plain(&problem, 300)))
        }
        Err(HandshakeError::Failure(Error::Io(e))) => {
            let tls = e.get_ref().and_then(|e| e.downcast_ref());
            let why = tls.and_then(explain_tls);
            Err(Failure::Unreachable(why.unwrap_or_else(|| e.to_string())))
        }
        Err(HandshakeError::Failure(e)) => {
            Err(Failure::Unreachable(output::plain(&e.to_string(), 300)))
        }
    }
}

/// Read until there is nothing more to come, and say what there is to say about commands.
fn read(mut socket: Socket, mut commands: Commands, silence: Duration) -> End {
    let mut end = None;
    let mut heard = Instant::now();
    loop {
        // While a command runs, there can be something to say before the server says anything.
        let left = silence.saturating_sub(heard.elapsed());
        let wait = match commands.is_busy() {
            true => left.min(TICK),
            false => left,
        };
        // Nothing at all would be to wait for ever.
        let wait = wait.max(Duration::from_millis(1));
        if socket.get_ref().sock.set_read_timeout(Some(wait)).is_err() {
            return end.unwrap_or(End::Gone);
        }
        let mut news = vec![];
        match socket.read() {
            Ok(message) => {
                heard = Instant::now();
                match message {
                    Message::Close(frame) => {
                        end = Some(match frame.map(|frame| frame.code.into()) {
                            Some(closed::REMOVED) => End::Removed,
                            Some(closed::REPLACED) => End::Replaced,
                            _ => End::Gone,
                        });
                    }
                    Message::Text(text) if end.is_none() => news = commands.hear(&text),
                    _ => {}
                }
            }
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                ) =>
            {
                if heard.elapsed() >= silence {
                    return end.unwrap_or(End::Gone);
                }
                news = commands.news();
            }
            Err(_) => return end.unwrap_or(End::Gone),
        }
        if end.is_none() && news.iter().any(|news| say(&mut socket, news).is_err()) {
            return End::Gone;
        }
    }
}

fn say(socket: &mut Socket, news: &FromHost) -> Result<()> {
    Ok(socket.send(Message::text(serde_json::to_string(news)?))?)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use rustls::{ServerConfig, ServerConnection};
    use tungstenite::protocol::CloseFrame;

    use super::*;

    type Theirs = WebSocket<StreamOwned<ServerConnection, TcpStream>>;

    /// Connect to a server that does this with the connection.
    fn with(
        silence: Duration,
        server: impl FnOnce(&mut Theirs) + Send + 'static,
    ) -> Result<Line, Failure> {
        let new_key = || caravel_protocol::messages::new_key().unwrap();
        let ca_key = new_key();
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = params.self_signed(&ca_key).unwrap();
        let issuer = rcgen::Issuer::new(params, ca_key);
        let key = new_key();
        let signed = |name: &str, key| {
            let params = rcgen::CertificateParams::new(vec![name.to_string()]).unwrap();
            params.signed_by(key, &issuer).unwrap()
        };
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![signed("localhost", &key).der().clone()],
                PrivateKeyDer::from_pem_slice(key.serialize_pem().as_bytes()).unwrap(),
            )
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let tls = ServerConnection::new(Arc::new(config)).unwrap();
            if let Ok(mut socket) = tungstenite::accept(StreamOwned::new(tls, tcp)) {
                server(&mut socket);
            }
        });
        let mut identity = Identity::new("web1".into(), ca.pem()).unwrap();
        let own = rcgen::KeyPair::from_pem(&identity.key).unwrap();
        identity.certificate = Some(signed("web1", &own).pem());
        let server = Server {
            host: "localhost".into(),
            port,
            package_info: true,
            orchestration: true,
        };
        let state = tempfile::TempDir::new().unwrap();
        Line::open_for(&server, &identity, state.path(), silence)
    }

    fn ended(line: Line) -> End {
        let start = Instant::now();
        while line.is_open() {
            assert!(start.elapsed() < Duration::from_secs(20), "still open");
            thread::sleep(Duration::from_millis(20));
        }
        line.end()
    }

    #[test]
    fn what_this_version_does_not_know_changes_nothing() {
        let line = with(SILENCE, |socket| {
            for message in [
                Message::text("{\"type\": \"run\", \"id\": \"../x\", \"command\": \"reboot\"}"),
                Message::text("rubbish"),
                Message::binary(vec![1; 1000]),
                Message::Ping("still there?".into()),
            ] {
                socket.send(message).unwrap();
            }
            // Only the ping has an answer.
            let answer = socket.read().unwrap();
            assert_eq!(answer, Message::Pong("still there?".into()));
            let frame = CloseFrame {
                code: closed::REPLACED.into(),
                reason: "".into(),
            };
            socket.close(Some(frame)).unwrap();
            while socket.read().is_ok() {}
        });
        // Only what comes after the answer ends it so.
        assert_eq!(ended(line.unwrap()), End::Replaced);
    }

    #[test]
    fn a_server_that_says_nothing_is_gone() {
        let line = with(Duration::from_millis(500), |_| {
            thread::sleep(Duration::from_secs(30));
        });
        assert_eq!(ended(line.unwrap()), End::Gone);
    }

    #[test]
    fn a_message_that_is_too_large_ends_it() {
        let line = with(SILENCE, |socket| {
            let _ = socket.send(Message::binary(vec![0; MOST_FOR_ORDER + 1]));
            while socket.read().is_ok() {}
        });
        assert_eq!(ended(line.unwrap()), End::Gone);
    }

    #[test]
    fn ending_it_does_not_wait_for_the_server() {
        let line = with(SILENCE, |_| thread::sleep(Duration::from_secs(30))).unwrap();
        assert!(line.is_open());
        let start = Instant::now();
        assert_eq!(line.end(), End::Gone);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
