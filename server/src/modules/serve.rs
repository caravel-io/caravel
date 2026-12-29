//! Requests about modules: from hosts that have joined, and from people and CI with an access token.

use std::io::Read;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::Result;
use axum::Json;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Extension, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use caravel_protocol::messages::MOST_FOR_JOINING;
use caravel_protocol::module::{
    HostedModule, MOST_VERSIONS, Stored, Versions, WantedFile, WantedModule, WantedVersions,
    check_name,
};
use caravel_protocol::output::{self, plain};
use caravel_protocol::{complain, say};
use hyper::body::Frame;
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;
use tokio::time::timeout;

use super::store::Store;
use crate::db::{By, Kept, Outcome};
use crate::http::{Failure, Peer, Shared, TRANSFER, Who, json, work};
use crate::limits::{Slot, Slots};
use crate::rights::Action;

/// How long a transfer may stand still.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long the folder with the modules may take for one thing. A dead NFS server takes for ever.
const DISK: Duration = Duration::from_secs(60);
/// How much of a file is in memory for each transfer.
const PART: usize = 128 * 1024;

pub struct Modules {
    store: Store,
    /// For each token, and in all. Whoever has one keeps it until the disk has answered, so a dead mount
    /// blocks this many threads and no more.
    uploads: Arc<Slots<String>>,
    /// For asking whether something may be uploaded.
    offers: Arc<Slots<String>>,
    downloads: Arc<Slots<String>>,
}

impl Modules {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            uploads: Slots::new(1, 2),
            offers: Slots::new(2, 8),
            downloads: Slots::new(2, 64),
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }
}

fn no(status: StatusCode, why: impl Into<String>) -> Failure {
    Failure(status, why.into())
}

pub(crate) fn busy() -> Failure {
    no(StatusCode::SERVICE_UNAVAILABLE, "the server is busy")
}

/// Work on the folder. What is wrong with it is in the log, and is not a problem of anything else.
async fn on_folder<T: Send + 'static>(
    slot: Slot<String>,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T, Failure> {
    let away = |why: &str| {
        complain!("{} modules: {}", output::error(), plain(why, 1000));
        let why = "the server cannot use its folder with the modules now; its log says more";
        no(StatusCode::INTERNAL_SERVER_ERROR, why)
    };
    let work = spawn_blocking(move || {
        let done = work();
        drop(slot);
        done
    });
    match timeout(DISK, work).await {
        Ok(Ok(Ok(done))) => Ok(done),
        Ok(Ok(Err(e))) => Err(away(&format!("{e:#}"))),
        Ok(Err(e)) => Err(away(&e.to_string())),
        Err(_) => Err(away("the folder does not answer")),
    }
}

/// Refuse a module that they may not do this to. It says so whether or not there is such a module.
fn check(who: &Who, action: Action, name: &str) -> Result<(), Failure> {
    if who.rights.may(action, name) {
        return Ok(());
    }
    let what = match action {
        Action::PublishModule => "publish",
        _ => "read",
    };
    let why = format!("{} may not {what} the module {name}", who.what());
    Err(no(StatusCode::FORBIDDEN, why))
}

fn invalid(e: anyhow::Error) -> Failure {
    no(StatusCode::BAD_REQUEST, format!("{e:#}"))
}

/// The version that someone asks for, if it is there and they may read it.
async fn wanted(app: &Shared, who: &Who, name: &str, tag: &str) -> Result<Kept, Failure> {
    check(who, Action::ReadModule, name)?;
    let (shared, asked) = (app.clone(), (name.to_string(), tag.to_string()));
    let found = work(move || shared.db.module(&asked.0, &asked.1)).await?;
    let why = match found {
        Some(kept) => match kept.removed_at {
            None => return Ok(kept),
            Some(at) => format!("{name} {tag} was removed from the server on {}", at.date()),
        },
        None => format!("the server has no {name} {tag}"),
    };
    Err(no(StatusCode::NOT_FOUND, why))
}

pub(crate) async fn find(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    from: Body,
) -> Result<Json<HostedModule>, Failure> {
    let asked: WantedModule = json(from).await?;
    asked.check().map_err(invalid)?;
    let kept = wanted(&app, &who, &asked.name, &asked.tag).await?;
    Ok(Json(kept.module))
}

/// The versions of a module that can still be used. An empty list if there is no such module.
pub(crate) async fn versions(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    from: Body,
) -> Result<Json<Versions>, Failure> {
    let WantedVersions { name } = json(from).await?;
    check_name(&name).map_err(invalid)?;
    check(&who, Action::ReadModule, &name)?;
    let tags = work(move || app.db.module_tags(&name, MOST_VERSIONS)).await?;
    Ok(Json(Versions { tags }))
}

/// A file on its way out.
struct Outgoing(mpsc::Receiver<std::io::Result<Bytes>>);

impl HttpBody for Outgoing {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::io::Result<Frame<Bytes>>>> {
        let part = self.0.poll_recv(cx);
        part.map(|part| part.map(|part| part.map(Frame::data)))
    }
}

pub(crate) async fn get(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    Extension(peer): Extension<Peer>,
    from: Body,
) -> Result<Response, Failure> {
    let asked: WantedFile = json(from).await?;
    asked.check().map_err(invalid)?;
    let kept = wanted(&app, &who, &asked.name, &asked.tag).await?;
    let mut files = kept.module.files();
    let Some((system, stored)) = files.find(|(_, file)| file.sha256 == asked.sha256) else {
        let why = format!("{} has no file with this SHA-256", kept.module);
        return Err(no(StatusCode::NOT_FOUND, why));
    };
    let slot = app
        .modules
        .downloads
        .take(who.key.clone())
        .ok_or_else(busy)?;
    let what = system.unwrap_or("code");
    let what = format!("{} downloads {}, {what}", who.name, kept.module);
    let answer = send_file(&app, slot, stored.clone(), &peer, &what).await?;
    if system.is_none() {
        let number = kept.number;
        work(move || app.db.module_fetched(number)).await?;
    }
    Ok(answer)
}

/// Send a file of the folder. Its place is taken until that is done. `what` is for the log.
pub(crate) async fn send_file(
    app: &Shared,
    slot: Slot<String>,
    stored: Stored,
    peer: &Peer,
    what: &str,
) -> Result<Response, Failure> {
    let (shared, size) = (app.clone(), stored.size);
    let open = move || shared.modules.store.read(&shared.db, &stored);
    let mut file = on_folder(slot.clone(), open).await?;
    say!("{what}");
    peer.may_take_longer();
    let (send, receive) = mpsc::channel(1);
    tokio::spawn(async move {
        let _slot = slot;
        let send = async {
            loop {
                let read = spawn_blocking(move || {
                    let mut part = vec![0; PART];
                    let n = file.read(&mut part)?;
                    part.truncate(n);
                    std::io::Result::Ok((file, part))
                });
                let part = match timeout(DISK, read).await {
                    Ok(Ok(Ok((same, part)))) => {
                        file = same;
                        part
                    }
                    // The receiver sees that something is missing.
                    _ => {
                        let gone = std::io::Error::other("the file cannot be read");
                        let _ = send.send(Err(gone)).await;
                        return;
                    }
                };
                if part.is_empty() {
                    return;
                }
                match timeout(PATIENCE, send.send(Ok(part.into()))).await {
                    Ok(Ok(())) => {}
                    _ => return,
                }
            }
        };
        let _ = timeout(TRANSFER, send).await;
    });
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_string()),
        (header::CONTENT_LENGTH, size.to_string()),
    ];
    Ok((headers, Body::new(Outgoing(receive))).into_response())
}

/// Refuse what cannot be published, before anyone sends it.
async fn judge(app: &Shared, who: &Who, new: &HostedModule) -> Result<bool, Failure> {
    // Its name decides about the right, so it must be one.
    new.check(app.modules.store.most_each).map_err(invalid)?;
    check(who, Action::PublishModule, &new.name)?;
    let slot = app.modules.offers.take(who.key.clone());
    let (shared, new) = (app.clone(), new.clone());
    let judge = on_folder(slot.ok_or_else(busy)?, move || {
        shared.modules.store.may_add(&shared.db, &new)
    });
    is_new(judge.await?)
}

fn is_new(outcome: Outcome) -> Result<bool, Failure> {
    match outcome {
        Outcome::New => Ok(true),
        Outcome::Same => Ok(false),
        Outcome::No(status, why) => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
            Err(no(status, why))
        }
    }
}

/// Someone asks whether they can publish this. The answer is whether it is new.
pub(crate) async fn offer(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    from: Body,
) -> Result<Json<bool>, Failure> {
    let new: HostedModule = json(from).await?;
    judge(&app, &who, &new).await.map(Json)
}

/// The parts of a body, as they come in.
struct Incoming {
    body: Body,
}

impl Incoming {
    /// The next part. `None` at the end.
    async fn next(&mut self) -> Result<Option<Bytes>, Failure> {
        loop {
            let next = std::future::poll_fn(|cx| Pin::new(&mut self.body).poll_frame(cx));
            return match timeout(PATIENCE, next).await {
                Ok(None) => Ok(None),
                Ok(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) if data.is_empty() => continue,
                    Ok(data) => Ok(Some(data)),
                    Err(_) => continue,
                },
                Ok(Some(Err(_))) => Err(no(StatusCode::BAD_REQUEST, "the upload ended early")),
                Err(_) => Err(no(StatusCode::REQUEST_TIMEOUT, "the upload stood still")),
            };
        }
    }
}

/// What the blocking side reads. It ends early if the sending side goes away without [`Part::End`].
enum Part {
    Data(Bytes),
    End,
}

struct Parts {
    from: mpsc::Receiver<Part>,
    now: Bytes,
    ended: bool,
}

impl Read for Parts {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        while self.now.is_empty() && !self.ended {
            match self.from.blocking_recv() {
                Some(Part::Data(data)) => self.now = data,
                Some(Part::End) => self.ended = true,
                None => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            }
        }
        let n = to.len().min(self.now.len());
        to[..n].copy_from_slice(&self.now.split_to(n));
        Ok(n)
    }
}

/// The length of the description in four bytes, the description, and all files one after the other.
pub(crate) async fn publish(
    State(app): State<Shared>,
    Extension(who): Extension<Who>,
    Extension(peer): Extension<Peer>,
    body: Body,
) -> Result<Json<bool>, Failure> {
    let slot = app.modules.uploads.take(who.key.clone()).ok_or_else(busy)?;
    let mut body = Incoming { body };
    let mut start = vec![];
    let early = || no(StatusCode::BAD_REQUEST, "the upload ended early");
    let length = loop {
        if let Some(length) = start.first_chunk::<4>() {
            let length = usize::try_from(u32::from_be_bytes(*length)).unwrap_or(usize::MAX);
            if length > MOST_FOR_JOINING {
                return Err(no(StatusCode::BAD_REQUEST, "this is not a valid request"));
            }
            if start.len() >= 4 + length {
                break length;
            }
        }
        start.extend_from_slice(&body.next().await?.ok_or_else(early)?);
    };
    let rest = Bytes::from(start.split_off(4 + length));
    let new: HostedModule = serde_json::from_slice(&start[4..])
        .map_err(|_| no(StatusCode::BAD_REQUEST, "this is not a valid request"))?;
    if !judge(&app, &who, &new).await? {
        return Ok(Json(false));
    }
    peer.may_take_longer();

    let by = By {
        who: who.name.clone(),
        way: format!("access token, from {}", peer.address()),
    };
    let (send, receive) = mpsc::channel(4);
    let (shared, name) = (app.clone(), new.to_string());
    let store = spawn_blocking(move || {
        let mut from = Parts {
            from: receive,
            now: rest,
            ended: false,
        };
        let store = &shared.modules.store;
        let done = store.add(&shared.db, &by, &new, None, &mut from);
        drop(slot);
        done
    });
    let pass_on = async {
        while let Some(data) = body.next().await? {
            match timeout(DISK, send.send(Part::Data(data))).await {
                Ok(Ok(())) => {}
                // It has seen enough, and says why. What still comes is not read.
                Ok(Err(_)) => return Ok(()),
                Err(_) => return Err(busy()),
            }
        }
        let _ = timeout(DISK, send.send(Part::End)).await;
        Ok(())
    };
    let passed = timeout(TRANSFER, pass_on).await;
    drop(send);
    match passed {
        Ok(result) => result?,
        Err(_) => return Err(no(StatusCode::REQUEST_TIMEOUT, "the upload took too long")),
    }
    // Its place is still taken, and is given back by the work itself.
    let done = match timeout(DISK, store).await {
        Ok(Ok(Ok(outcome))) => outcome,
        Ok(Ok(Err(e))) => {
            complain!(
                "{} modules: {}",
                output::error(),
                plain(&format!("{e:#}"), 1000)
            );
            let why = "the server could not store the module; its log says more";
            return Err(no(StatusCode::INTERNAL_SERVER_ERROR, why));
        }
        _ => return Err(busy()),
    };
    let is_new = is_new(done)?;
    if is_new {
        say!("{} published {name}", who.name);
    }
    Ok(Json(is_new))
}
