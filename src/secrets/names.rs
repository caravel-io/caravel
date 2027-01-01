//! The names and keys in `secrets.toml`: what is allowed, whether a command adds it or somebody writes it there.

use std::fmt;

use anyhow::{Context as _, Result, bail};

use super::{COMMON, Config, Readers, SECRETS_FILE, parse_recipient};
use caravel_protocol::keys;

use crate::output;

/// One of the two lists of keys in `secrets.toml`.
#[derive(Clone, Copy, PartialEq)]
pub enum Group {
    Admins,
    Hosts,
}

impl Group {
    pub fn key(self) -> &'static str {
        match self {
            Self::Admins => "admins",
            Self::Hosts => "hosts",
        }
    }

    pub fn of(self, config: &Config) -> &Readers {
        match self {
            Self::Admins => &config.admins,
            Self::Hosts => &config.hosts,
        }
    }
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "[{}] in {SECRETS_FILE}", self.key())
    }
}

/// Refuse a private key without repeating any of it.
pub fn refuse_private(text: &str) -> Result<()> {
    let found = keys::begun_in(text);
    if let Some(what) = found.filter(|what| !what.contains("private key")) {
        bail!(
            "that is {what}, which has nothing to do with secrets. Make a new one, as it may be in the history of your shell"
        );
    }
    if let Some(what) = found {
        bail!(
            "that is {what}, which must never leave its machine. Anyone who saw it can read \
             the same secrets, and it may be in the history of your shell: make a new key, and \
             give the public one, which begins with `age1`"
        );
    }
    Ok(())
}

/// A host's name becomes the name of its files, and all of them are shown to people who decide by
/// them. The name is not repeated, as it may be anything that was pasted in the wrong place.
pub fn check_name(group: Group, name: &str) -> Result<()> {
    refuse_private(name)?;
    let fits = !name.is_empty() && name.chars().count() <= 64;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    match group {
        Group::Hosts if name == COMMON => {
            bail!("no host can be called {COMMON}, as all hosts can read data/{COMMON}.cvl")
        }
        Group::Hosts if fits && name.chars().all(plain) => Ok(()),
        Group::Hosts if fits && name.chars().all(|c| plain(c) || c == '.') => bail!(
            "a host goes by its short name, without the domain, as `caravel facts \
             network.hostname` prints on it"
        ),
        Group::Hosts => bail!("the name of a host has only letters, digits, `-` and `_`"),
        Group::Admins
            if fits
                && name.trim() == name
                && (name.chars()).all(|c| {
                    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | '+' | '\\' | ' ')
                }) =>
        {
            Ok(())
        }
        Group::Admins => bail!(
            "the name of an admin has only letters, digits, spaces and `-_.@+\\`, and at most 64 of them"
        ),
    }
}

/// One key under two names is a mistake with consequences: whoever gives their own key for
/// that of a host has locked the host out, and a host with the key of an admin can read everything.
pub fn refuse_shared_key(config: &Config, group: Group, name: &str, public: &str) -> Result<()> {
    for other in [Group::Admins, Group::Hosts] {
        let mut others =
            (other.of(config).iter()).filter(|(listed, _)| other != group || *listed != name);
        if let Some((name, _)) = others.clone().find(|(_, key)| *key == public) {
            bail!(
                "that is the key of {}, in {other}. Each name needs a key of its own: `caravel secrets key show` \
                 prints yours, and with --host that of the machine that it runs on",
                output::plain(name, usize::MAX)
            );
        }
        if other != group && others.any(|(listed, _)| listed == name) {
            bail!("{name} is in {other} already; use another name");
        }
    }
    Ok(())
}

/// All of a `secrets.toml` that somebody may have written by hand.
pub(super) fn check(config: &Config) -> Result<()> {
    for group in [Group::Admins, Group::Hosts] {
        for (name, key) in group.of(config) {
            // Not with the name around it, as it is what may not be shown.
            refuse_private(name)?;
            let at = || format!("{:?} in [{}]", output::plain(name, 64), group.key());
            check_name(group, name).with_context(at)?;
            refuse_private(key).with_context(at)?;
            parse_recipient(name, key)?;
            refuse_shared_key(config, group, name, key).with_context(at)?;
        }
    }
    Ok(())
}
