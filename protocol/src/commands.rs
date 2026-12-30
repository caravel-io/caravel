//! Commands on hosts: what the server, its hosts and whoever sends one say to each other. How it works, and what it has to hold out
//! against, is in `docs/dev/SERVER_SECURITY.md`.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::OffsetDateTime;

use crate::messages::nonce;

/// The longest command. Linux allows twice as much in one variable.
pub const MOST_TEXT: usize = 64 * 1024;
/// The largest message to a host: a command of which every character is written as an escape.
pub const MOST_FOR_ORDER: usize = 6 * MOST_TEXT + 16 * 1024;
/// How much is kept of each stream, on the host and on the server.
pub const MOST_KEPT: u64 = 1024 * 1024;
/// How much of a stream one message has at most. As base64, it fits into one with room to spare.
pub const PIECE: usize = 32 * 1024;
/// How long a command waits for a host and may run if nobody says so, as people write it.
pub const WAIT: &str = "10m";
pub const TIMEOUT: &str = "5m";
/// The most that one can ask for, in seconds.
pub const MOST_WAIT: u64 = 7 * 86400;
pub const MOST_TIME: u64 = 86400;

/// How many a host runs at once.
pub const MOST_AT_ONCE: usize = 8;

/// The ID of a command: 128 random bits, as text. It is a part of the names of files, so nothing else is ever accepted as one.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    pub fn random() -> Result<Self> {
        let mut text = nonce()?;
        text.truncate(32);
        Ok(Self(text))
    }

    pub fn parse(text: &str) -> Result<Self> {
        if text.len() != 32 || !is_hex(text) {
            bail!("this is not the ID of a command");
        }
        Ok(Self(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// As people see it, and can name it.
    pub fn short(&self) -> &str {
        self.0.get(..8).unwrap_or(&self.0)
    }
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The beginning of an ID, as people type it. It goes into a query, so it is checked too.
pub fn start_of_id(text: &str) -> Result<String> {
    let text = text.trim().to_lowercase();
    if !(4..=32).contains(&text.len()) || !is_hex(&text) {
        bail!("{text:?} is not the ID of a command, or at least 4 characters of its beginning");
    }
    Ok(text)
}

impl TryFrom<String> for Id {
    type Error = anyhow::Error;

    fn try_from(text: String) -> Result<Self> {
        Self::parse(&text)
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        id.0
    }
}

/// A command, on its way to a host.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Order {
    pub id: Id,
    pub command: String,
    /// Who sent it, as far as the server knows.
    pub who: String,
    pub sensitive: bool,
    /// Seconds left to start it. Not a moment, as clocks differ.
    pub start_within: u64,
    /// Seconds that it may run.
    pub timeout: u64,
}

/// What the server says to a host.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToHost {
    Run(Order),
    /// What the server has of the output of a command that it sent before, and that it wants the rest.
    Want {
        id: Id,
        stdout: u64,
        stderr: u64,
        /// It takes no more output, and only wants the result.
        enough: bool,
    },
    Stop {
        id: Id,
    },
    /// It has the result.
    Stored {
        id: Id,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
}

/// Bytes, which are base64 in JSON.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Bytes(pub Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        let bytes = STANDARD.decode(text).map_err(serde::de::Error::custom)?;
        Ok(Self(bytes))
    }
}

/// What a host says to the server.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromHost {
    /// The next part of what a command printed. The server answers with [`ToHost::Want`].
    Piece {
        id: Id,
        stream: Stream,
        /// How much of this stream came before.
        at: u64,
        data: Bytes,
    },
    Done {
        id: Id,
        #[serde(flatten)]
        done: Done,
    },
}

/// How a command ended.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum End {
    /// By itself, with a code.
    Exited,
    TimedOut,
    Canceled,
    /// It never started, and never will.
    Refused,
    /// Whether it ran cannot be known, or how it ended.
    Unknown,
}

/// The result of a command on one host.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Done {
    pub end: End,
    /// 128 and the number of the signal if that ended it, as a shell says it.
    pub code: Option<i32>,
    /// Why it did not start, or what else there is to say.
    pub error: Option<String>,
    /// How much it printed in all.
    pub stdout: u64,
    pub stderr: u64,
    pub duration_ms: u64,
}

impl Done {
    /// One that has nothing but a reason.
    pub fn because(end: End, why: impl Into<String>) -> Self {
        Self {
            end,
            code: None,
            error: Some(why.into()),
            stdout: 0,
            stderr: 0,
            duration_ms: 0,
        }
    }
}

/// How a command stands on one host.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The host does not have it yet.
    Waiting,
    /// It was sent, and there is no result yet.
    Running,
    Ok,
    Failed,
    TimedOut,
    Canceled,
    Refused,
    Expired,
    Unknown,
}

impl State {
    pub const ALL: [Self; 9] = [
        Self::Waiting,
        Self::Running,
        Self::Ok,
        Self::Failed,
        Self::TimedOut,
        Self::Canceled,
        Self::Refused,
        Self::Expired,
        Self::Unknown,
    ];

    /// Only an exit with 0 is a success, whatever else a host says.
    pub fn of(done: &Done) -> Self {
        match (done.end, done.code) {
            (End::Exited, Some(0)) => Self::Ok,
            (End::Exited, Some(_)) => Self::Failed,
            (End::Exited, None) | (End::Unknown, _) => Self::Unknown,
            (End::TimedOut, _) => Self::TimedOut,
            (End::Canceled, _) => Self::Canceled,
            (End::Refused, _) => Self::Refused,
        }
    }

    pub fn is_final(self) -> bool {
        !matches!(self, Self::Waiting | Self::Running)
    }
}

/// Refuse what cannot be a command, or should not be sent as one.
pub fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        bail!("the command is empty");
    }
    if text.len() > MOST_TEXT {
        bail!("the command is longer than 64 KB; have the host get a script instead");
    }
    if text.contains('\0') {
        bail!("the command holds a null character");
    }
    let small = text.to_lowercase();
    let pem = small.contains("-----begin") && small.contains("private key-----");
    for (found, what) in [
        (small.contains("cvl1-"), "a pre-shared key"),
        (small.contains("cvlt1-"), "an access token"),
        (
            small.contains("age-secret-key-"),
            "a private key for secrets",
        ),
        (pem, "a private key"),
    ] {
        if found {
            // Without the text.
            bail!("the command holds {what}, which no command needs; it was not sent");
        }
    }
    Ok(())
}

// --- for people, on the server or on a laptop ----------------------------------

/// Asks which hosts there are. For people with an access token.
#[derive(Serialize, Deserialize)]
pub struct WantedHosts {
    /// Names, or patterns such as `web*`.
    pub hosts: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FoundHost {
    pub name: String,
    pub online: bool,
}

/// A command to run.
#[derive(Serialize, Deserialize)]
pub struct NewCommand {
    pub command: String,
    /// Names, and no patterns: the ones that whoever sends it has seen.
    pub hosts: Vec<String>,
    pub sensitive: bool,
    /// Seconds.
    pub wait: u64,
    pub timeout: u64,
}

#[derive(Serialize, Deserialize)]
pub struct MadeCommand {
    pub id: Id,
}

#[derive(Serialize, Deserialize)]
pub struct NamedCommand {
    /// The ID, or its beginning.
    pub id: String,
}

/// Asks what is new about a command.
#[derive(Serialize, Deserialize)]
pub struct Look {
    pub id: String,
    /// The number in the last [`Progress`], for output that comes after that.
    pub after: i64,
    /// That of the last one too. The server waits a moment if nothing has changed.
    pub mark: String,
}

/// A command, as it was sent.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Sent {
    pub id: Id,
    /// `None` if it is sensitive.
    pub command: Option<String>,
    pub sensitive: bool,
    pub by: String,
    #[serde(with = "time::serde::rfc3339")]
    pub made_at: OffsetDateTime,
    /// Until when a host can get it.
    #[serde(with = "time::serde::rfc3339")]
    pub until: OffsetDateTime,
    pub timeout_seconds: u64,
}

/// A command in a list.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Listed {
    #[serde(flatten)]
    pub sent: Sent,
    /// How many hosts there are in each state.
    pub hosts: BTreeMap<String, u64>,
}

/// How a command stands on a host.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct OnHost {
    pub name: String,
    pub state: State,
    /// `None` if that is not known.
    pub online: Option<bool>,
    pub code: Option<i32>,
    pub error: Option<String>,
    pub duration_ms: Option<u64>,
    /// How much it printed in all, of which there may be less here.
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
}

/// Some output of a host.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Printed {
    pub host: String,
    pub stream: Stream,
    pub data: Bytes,
}

/// How a command stands, and the output that is new.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Progress {
    pub sent: Sent,
    pub hosts: Vec<OnHost>,
    pub output: Vec<Printed>,
    /// For the next [`Look`].
    pub after: i64,
    pub mark: String,
    /// Whether there is more output already.
    pub more: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hex_is_an_id() {
        let id = Id::random().unwrap();
        assert_eq!(Id::parse(id.as_str()).unwrap(), id);
        assert_eq!(id.short().len(), 8);
        let long = "0".repeat(33);
        let upper = "A".repeat(32);
        let path = format!("../{}", "a".repeat(29));
        let newline = format!("{}\n", "a".repeat(31));
        for wrong in ["", "abc", &long, &upper, &path, &newline, &"é".repeat(16)] {
            assert!(Id::parse(wrong).is_err(), "{wrong:?}");
            let json = serde_json::json!({"type": "stop", "id": wrong});
            assert!(serde_json::from_value::<ToHost>(json).is_err(), "{wrong:?}");
        }
        assert_eq!(start_of_id(" 3F1c ").unwrap(), "3f1c");
        for wrong in ["", "abc", "a%c_", "a*b*", &long] {
            assert!(start_of_id(wrong).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn keys_of_caravel_are_not_sent() {
        for text in [
            "echo cvl1-00 > /root/psk",
            "TOKEN=cvlt1-00 x",
            "echo AGE-SECRET-KEY-1QQ",
            "cat > k <<X\n-----BEGIN EC PRIVATE KEY-----\n",
        ] {
            let error = check_text(text).unwrap_err().to_string();
            assert!(error.contains("which no command needs"), "{error}");
            assert!(!error.contains("00") && !error.contains("1QQ"));
        }
        for text in ["", " \n", "a\0b", &"x".repeat(MOST_TEXT + 1)] {
            assert!(check_text(text).is_err());
        }
        check_text(&"x".repeat(MOST_TEXT)).unwrap();
        check_text("mysql -psecret; cat /etc/ssl/private.pem").unwrap();
    }

    #[test]
    fn everything_fits_into_one_message() {
        let order = Order {
            id: Id::random().unwrap(),
            command: "\u{1}".repeat(MOST_TEXT),
            who: "x".repeat(200),
            sensitive: false,
            start_within: MOST_WAIT,
            timeout: MOST_TIME,
        };
        let size = serde_json::to_string(&ToHost::Run(order)).unwrap().len();
        assert!(size < MOST_FOR_ORDER, "{size}");
        let piece = FromHost::Piece {
            id: Id::random().unwrap(),
            stream: Stream::Stderr,
            at: u64::MAX,
            data: Bytes(vec![255; PIECE]),
        };
        let size = serde_json::to_string(&piece).unwrap().len();
        assert!(size < crate::messages::MOST_FOR_MESSAGE, "{size}");
    }

    #[test]
    fn only_an_exit_with_0_is_a_success() {
        let done = |end, code| Done {
            code,
            ..Done::because(end, "")
        };
        assert_eq!(State::of(&done(End::Exited, Some(0))), State::Ok);
        assert_eq!(State::of(&done(End::Exited, Some(1))), State::Failed);
        assert_eq!(State::of(&done(End::Exited, None)), State::Unknown);
        for end in [End::TimedOut, End::Canceled, End::Refused, End::Unknown] {
            let state = State::of(&done(end, Some(0)));
            assert!(state != State::Ok && state.is_final(), "{end:?}");
        }
    }
}
