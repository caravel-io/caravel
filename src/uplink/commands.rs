//! What the open connection does with commands: it takes them, and passes on what is in their files. See [`crate::commands`].

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use caravel_protocol::commands::{Bytes, Done, End, FromHost, Id, PIECE, Stream, ToHost};

use crate::commands::{Folder, Standing, part};
use crate::output;

/// How often to look for output that is new.
pub const TICK: Duration = Duration::from_millis(100);
/// How long to wait for an answer of the server before saying something again.
const PATIENCE: Duration = Duration::from_secs(30);

/// The commands that the server waits for.
pub struct Commands {
    folder: Folder,
    going: BTreeMap<Id, Going>,
}

/// What the server knows about one of them.
#[derive(Default)]
struct Going {
    stdout: u64,
    stderr: u64,
    enough: bool,
    /// When something was sent that it has not answered yet. There is only one such message for each command, so that a server that is
    /// slow is not sent more and more.
    unanswered: Option<Instant>,
}

impl Commands {
    pub fn new(state: &Path) -> Self {
        Self {
            folder: Folder::of(state),
            going: BTreeMap::new(),
        }
    }

    /// Whether there may soon be something to say.
    pub fn is_busy(&self) -> bool {
        !self.going.is_empty()
    }

    /// Do what the server says. Text that this version does not understand changes nothing.
    pub fn hear(&mut self, text: &str) -> Vec<FromHost> {
        let Ok(message) = serde_json::from_str(text) else {
            return vec![];
        };
        self.act(message).unwrap_or_else(|(id, e)| {
            // Such as a full disk. It has not started, as that comes after the file.
            let why = format!("it could not be started: {e:#}");
            complain!("{} command {}: {why}", output::warning(), id.short());
            let done = Done::because(End::Refused, why);
            vec![FromHost::Done { id, done }]
        })
    }

    fn act(&mut self, message: ToHost) -> Result<Vec<FromHost>, (Id, anyhow::Error)> {
        match message {
            ToHost::Run(order) => {
                self.folder
                    .take(&order)
                    .map_err(|e| (order.id.clone(), e))?;
                self.going.insert(order.id, Going::default());
            }
            ToHost::Want {
                id,
                stdout,
                stderr,
                enough,
            } => {
                let going = Going {
                    stdout,
                    stderr,
                    enough,
                    unanswered: None,
                };
                self.going.insert(id, going);
            }
            ToHost::Stop { id } => {
                if let Err(e) = self.folder.stop(&id) {
                    let id = id.short();
                    complain!(
                        "{} command {id} cannot be stopped: {e:#}",
                        output::warning()
                    );
                }
            }
            ToHost::Stored { id } => {
                self.folder.forget_output(&id);
                self.going.remove(&id);
            }
        }
        Ok(self.news())
    }

    /// What there is to say now.
    pub fn news(&mut self) -> Vec<FromHost> {
        let mut news = vec![];
        for (id, going) in &mut self.going {
            if going.unanswered.is_some_and(|at| at.elapsed() < PATIENCE) {
                continue;
            }
            match next(&self.folder, id, going) {
                Ok(Some(message)) => {
                    going.unanswered = Some(Instant::now());
                    news.push(message);
                }
                Ok(None) => {}
                Err(e) => {
                    going.unanswered = Some(Instant::now());
                    complain!("{} command {}: {e:#}", output::warning(), id.short());
                }
            }
        }
        news
    }
}

/// The next thing to say about a command: some output, and at the end its result.
fn next(folder: &Folder, id: &Id, going: &Going) -> Result<Option<FromHost>> {
    // First how it stands, and then its output: once there is a result, there is no more of that.
    let standing = match folder.standing(id)? {
        Standing::None => Standing::Done(folder.rule_out(id)?),
        standing => standing,
    };
    for (stream, at) in [
        (Stream::Stdout, going.stdout),
        (Stream::Stderr, going.stderr),
    ] {
        if going.enough {
            break;
        }
        let data = part(&folder.printed(id, stream), at, PIECE)?;
        if !data.is_empty() {
            return Ok(Some(FromHost::Piece {
                id: id.clone(),
                stream,
                at,
                data: Bytes(data),
            }));
        }
    }
    Ok(match standing {
        Standing::Done(done) => Some(FromHost::Done {
            id: id.clone(),
            done,
        }),
        _ => None,
    })
}
