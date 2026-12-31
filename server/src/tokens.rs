//! Making access tokens, on the command line and in the web GUI.

use std::time::Duration;

use anyhow::Result;
use caravel_devkit::units::length;
use caravel_protocol::messages::{AccessToken, Fingerprint};
use caravel_protocol::time::with_date;
use time::OffsetDateTime;

use crate::accounts;
use crate::db::{By, Db, has_no_end};
use crate::rights::{Action, Rights};

const DAY: Duration = Duration::from_secs(86400);

pub struct NewToken<'a> {
    /// The account that it belongs to.
    pub owner: &'a str,
    pub name: &'a str,
    pub rights: &'a Rights,
    /// How long it works. A year unless given, and 30 days if it can run commands.
    pub time: Option<Duration>,
}

/// How long a token works, such as `90d`, or `forever` for one without an end.
pub fn lifetime(text: &str) -> Result<Duration> {
    match text {
        "forever" => Ok(Duration::MAX),
        text => length(text),
    }
}

/// Until when it works, as `until 2027-01-30 12:00` or `without an end`.
pub fn how_long(until: OffsetDateTime) -> String {
    match has_no_end(until) {
        true => "without an end".into(),
        false => format!("until {}", with_date(until)),
    }
}

pub struct Made {
    /// The token itself. Only its hash is stored, so this is the only time that anyone sees it.
    pub text: String,
    pub until: OffsetDateTime,
}

/// Make a token, or say why not.
pub fn make(db: &Db, ca: Fingerprint, by: &By, new: &NewToken) -> Result<Result<Made, String>> {
    let days = match new.rights.may_some(Action::RunCommands) {
        true => 30,
        false => 365,
    };
    let time = new.time.unwrap_or(DAY * days);
    let token = AccessToken::generate(ca)?;
    let hash = accounts::hash(&token.secret);
    let added = db.add_token(by, new.owner, new.name, &hash, new.rights, time)?;
    Ok(added.map(|until| Made {
        text: token.text(),
        until,
    }))
}
