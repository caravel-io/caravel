//! What several resources need.

use std::path::{Component, Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, bail};
use nix::unistd::{Group, Uid, User};
use schemars::JsonSchema;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::place::Place;

/// Shown in place of what a `sensitive` resource holds.
pub const SENSITIVE: &str = "(sensitive)";

/// The `PATH` given to programs, rather than whatever Caravel was started with.
pub const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// A program run with [`PATH`], and in English, as its messages may be read or shown.
pub fn tool(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("PATH", PATH).env("LC_ALL", "C");
    command
}

/// Text as one word of a shell command.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The first line of files that belong to Caravel as a whole.
pub const MANAGED: &str = "# Managed by Caravel.\n";

/// Refuse to take over a file at `path` that Caravel did not make. `instead` is what to do.
pub fn refuse_foreign(path: &Path, instead: &str) -> Result<()> {
    match Place::find(path)?.read()? {
        Some((_, content)) if !content.starts_with(MANAGED.as_bytes()) => bail!(
            "{} exists and is not from Caravel; {instead}",
            path.display()
        ),
        _ => Ok(()),
    }
}

/// Changes user without a login session. Part of util-linux.
const SETPRIV: &str = "/usr/bin/setpriv";

/// `program`, started as `user`, with their groups.
pub fn as_user(user: Option<&User>, program: &str) -> Result<Command> {
    let me = Uid::effective();
    let Some(user) = user.filter(|u| u.uid != me) else {
        return Ok(Command::new(program));
    };
    if !me.is_root() {
        bail!("only root can run a command as {:?}", user.name);
    }
    if !Path::new(SETPRIV).exists() {
        bail!("running a command as another user needs {SETPRIV}, from util-linux");
    }
    let mut setpriv = Command::new(SETPRIV);
    setpriv
        .arg(format!("--reuid={}", user.uid))
        .arg(format!("--regid={}", user.gid))
        .args(["--init-groups", "--", program]);
    Ok(setpriv)
}

/// `ensure` for a resource that is either there or not. One with more states has its own.
#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A path without "//", "/./" or a trailing slash, so that one file has one name.
pub fn clean(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| *c != Component::CurDir)
        .collect()
}

/// Reject a `path` parameter that is relative or has `..` in it.
pub fn check_path(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        bail!("path must be absolute, got {path:?}");
    }
    if path.components().any(|c| c == Component::ParentDir) {
        bail!("path must not contain '..'");
    }
    Ok(())
}

/// The bits of an octal `mode`.
pub fn parse_mode(mode: &str) -> Result<u32> {
    let valid = (3..=4).contains(&mode.len()) && mode.bytes().all(|b| (b'0'..=b'7').contains(&b));
    if !valid {
        bail!("mode must be an octal string such as \"0644\", got {mode:?}");
    }
    Ok(u32::from_str_radix(mode, 8)?)
}

/// The `owner`, `group` and `mode` of a resource that creates a file.
pub fn check_permissions(
    ensure: Ensure,
    owner: Option<&String>,
    group: Option<&String>,
    mode: Option<&String>,
) -> Result<()> {
    if ensure == Ensure::Absent && (owner.is_some() || group.is_some() || mode.is_some()) {
        bail!("owner, group and mode are not valid with ensure = \"absent\"");
    }
    mode.map_or(Ok(()), |m| parse_mode(m).map(|_| ()))
}

pub fn find_user(name: &str) -> Result<Option<User>> {
    User::from_name(name).with_context(|| format!("looking up user {name:?}"))
}

pub fn find_group(name: &str) -> Result<Option<Group>> {
    Group::from_name(name).with_context(|| format!("looking up group {name:?}"))
}

/// The user called `name`, who must exist.
pub fn need_user(name: &str) -> Result<User> {
    find_user(name)?.with_context(|| format!("user {name:?} does not exist"))
}

/// The group called `name`, which must exist.
pub fn need_group(name: &str) -> Result<Group> {
    find_group(name)?.with_context(|| format!("group {name:?} does not exist"))
}

/// The numbers of an `owner` and a `group`, which must exist.
pub fn ids(owner: Option<&String>, group: Option<&String>) -> Result<(Option<u32>, Option<u32>)> {
    let owner = owner.map(|name| need_user(name)).transpose()?;
    let group = group.map(|name| need_group(name)).transpose()?;
    Ok((owner.map(|u| u.uid.as_raw()), group.map(|g| g.gid.as_raw())))
}

/// The home directory of `user`, or of the user running Caravel.
pub fn home_of(user: Option<&User>) -> PathBuf {
    let home = match user {
        Some(user) => Some(user.dir.clone()),
        None => (User::from_uid(Uid::effective()).ok().flatten()).map(|u| u.dir),
    };
    home.unwrap_or_else(|| "/".into())
}

pub fn supported(kind: &str) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("{kind} only works on Linux so far");
    }
    Ok(())
}

/// Check a short name that is used for a file: letters, digits and those in `others`.
pub fn check_name(name: &str, others: &str) -> Result<()> {
    let fits = |c: char| c.is_ascii_alphanumeric() || others.contains(c);
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(fits) {
        let shown: Vec<_> = others.chars().map(|c| format!("'{c}'")).collect();
        bail!(
            "name can hold letters, digits, {}, got {name:?}",
            shown.join(" and ")
        );
    }
    Ok(())
}

/// A resource for a test, with the parameters `required` and `more`, which may replace them.
#[cfg(test)]
pub fn example<R: super::Resource>(
    mut required: serde_json::Value,
    more: serde_json::Value,
) -> Result<R> {
    if let (Some(all), serde_json::Value::Object(more)) = (required.as_object_mut(), more) {
        all.extend(more);
    }
    let resource: R = serde_json::from_value(required)?;
    resource.validate()?;
    Ok(resource)
}
