//! Public keys that may log in over SSH.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use nix::unistd::{Group, User};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::file::{self, File};
use super::{Context, Resource, State};
use crate::place::Place;
use crate::report::Change;

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}

/// SSH public keys that may log in as a user.
///
/// Keys go in the user's own `~/.ssh/authorized_keys`, which is created if needed, along
/// with `~/.ssh`. Set `path` to keep them elsewhere, which sshd must be told about with
/// `AuthorizedKeysFile`. The file belongs to the user, who can change it, unless `owner`
/// says otherwise: with `owner = "root"` and a directory of root's, only root can.
///
/// Keys that are not declared are left alone unless `exact` is set. A declared key replaces
/// a line with the same key but other options or another comment.
///
/// ```lua
/// caravel.core.AuthorizedKey{
///   user = "ann",
///   path = "/etc/ssh/keys/ann",
///   owner = "root",
///   key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g ann@laptop",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedKey {
    /// User the keys log in as. Must exist, except to remove keys.
    pub user: String,
    /// The key, as in a `.pub` file. Options such as `from="10.0.0.0/8"` can come first.
    /// Exactly one of `key` and `keys`.
    pub key: Option<String>,
    /// Several keys.
    pub keys: Option<Vec<String>>,
    /// Absolute path of the file, instead of the one in the user's home directory. Its
    /// directory must exist.
    pub path: Option<PathBuf>,
    /// User who owns the file, and so can change it. Defaults to `user`.
    pub owner: Option<String>,
    /// Group of the file. Defaults to the user's own group, and is left alone if someone
    /// else is the `owner`.
    pub group: Option<String>,
    /// Octal mode of the file. Defaults to `"0600"`, or to `"0644"` if someone else is the
    /// `owner`, as sshd reads the file as `user`, who must be able to.
    pub mode: Option<String>,
    /// Whether the keys may log in. Defaults to `"present"`.
    #[serde(default)]
    pub ensure: Ensure,
    /// Remove every key that is not listed here. All keys in the file must then be in this
    /// one declaration.
    #[serde(default)]
    pub exact: bool,
}

/// What an `AuthorizedKey` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct AuthorizedKeyHandle {
    /// The user as declared.
    user: String,
    /// The file that holds the keys; `nil` if the user does not exist and no path is set.
    path: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

/// One key of an authorized_keys file.
struct Key {
    /// The key itself, decoded.
    blob: Vec<u8>,
    comment: String,
}

/// Split off the first word. Quotes can hold spaces, as in `command="a b"`.
fn word(text: &str) -> (&str, &str) {
    let mut quoted = false;
    let mut escaped = false;
    let end = text.find(|c: char| {
        let stop = !quoted && (c == ' ' || c == '\t');
        if c == '"' && !escaped {
            quoted = !quoted;
        }
        escaped = c == '\\' && !escaped;
        stop
    });
    let (first, rest) = text.split_at(end.unwrap_or(text.len()));
    (first, rest.trim_start_matches([' ', '\t']))
}

/// Whether `blob` is whole: a series of values, each after its length, the first of which is
/// the key type.
fn is_whole(blob: &[u8], kind: &str) -> bool {
    let mut rest = blob;
    let mut first = true;
    while !rest.is_empty() {
        let Some((length, after)) = rest.split_first_chunk::<4>() else {
            return false;
        };
        let Some((value, after)) = after.split_at_checked(u32::from_be_bytes(*length) as usize)
        else {
            return false;
        };
        if first && value != kind.as_bytes() {
            return false;
        }
        first = false;
        rest = after;
    }
    !first && blob.len() > 4 + kind.len()
}

/// Read a line, with or without options before the key.
fn parse(line: &str) -> Option<Key> {
    let read = |text: &str| {
        let (kind, rest) = word(text);
        let (encoded, comment) = word(rest);
        let blob = STANDARD.decode(encoded).ok()?;
        is_whole(&blob, kind).then(|| Key {
            blob,
            comment: comment.trim_end().to_string(),
        })
    };
    let line = line.trim();
    read(line).or_else(|| read(word(line).1))
}

/// As `ssh-keygen -l` shows it.
fn fingerprint(blob: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(blob)))
}

impl AuthorizedKey {
    fn declared(&self) -> impl Iterator<Item = &str> {
        let keys = self.key.iter().chain(self.keys.iter().flatten());
        keys.map(|k| k.trim())
    }

    /// Where the keys are, for people and for telling declarations apart.
    fn target(&self) -> String {
        match &self.path {
            Some(path) => clean(path).display().to_string(),
            None => format!("~{}/.ssh/authorized_keys", self.user),
        }
    }

    fn user(&self) -> Result<Option<User>> {
        User::from_name(&self.user).with_context(|| format!("looking up user {:?}", self.user))
    }

    /// The directory to look after, if it is the user's own, and the file.
    fn files(&self, user: Option<&User>) -> Result<(Option<File>, File)> {
        let known = || user.with_context(|| format!("user {:?} does not exist", self.user));
        let (dir, path) = match &self.path {
            Some(path) => (None, clean(path)),
            None => {
                let dir = clean(&known()?.dir).join(".ssh");
                let path = dir.join("authorized_keys");
                (Some(dir), path)
            }
        };
        let mut file = File {
            path,
            nested: dir.is_some(),
            ..File::default()
        };
        if self.ensure == Ensure::Absent {
            // Taking a key out leaves the rest as it is.
            return Ok((None, file));
        }

        let user = known()?;
        let own_group = Group::from_gid(user.gid)?.map(|g| g.name);
        let theirs = self.owner.as_ref().is_none_or(|owner| *owner == user.name);
        let dir = dir.map(|path| File {
            path,
            ensure: file::Ensure::Directory,
            owner: Some(user.name.clone()),
            group: own_group.clone(),
            mode: Some("0700".into()),
            ..File::default()
        });
        file.owner = self.owner.clone().or_else(|| Some(user.name.clone()));
        file.group = self.group.clone().or(own_group.filter(|_| theirs));
        // sshd reads it as the user.
        let mode = if theirs { "0600" } else { "0644" };
        file.mode = self.mode.clone().or_else(|| Some(mode.into()));
        Ok((dir, file))
    }

    fn read(&self, path: &Path) -> Result<Option<String>> {
        let place = Place::find(path)?;
        let Some(meta) = place.lstat()? else {
            return Ok(None);
        };
        if meta.is_symlink() {
            bail!(
                "{} is a symlink, which is not followed; remove it first",
                path.display()
            );
        }
        if !meta.is_file() {
            bail!("{} is not a file", path.display());
        }
        let bytes =
            std::fs::read(place.path()?).with_context(|| format!("reading {}", path.display()))?;
        let text = String::from_utf8(bytes)
            .ok()
            .with_context(|| format!("{} is not UTF-8 text", path.display()))?;
        Ok(Some(text))
    }

    /// The file as it should be.
    fn edited(&self, current: &str) -> String {
        let wanted: Vec<(&str, Option<Key>)> = self.declared().map(|k| (k, parse(k))).collect();
        let mut placed = vec![false; wanted.len()];
        let mut lines: Vec<&str> = vec![];
        for line in current.lines() {
            let text = line.trim();
            if text.is_empty() || text.starts_with('#') {
                lines.push(line);
                continue;
            }
            let found = parse(text).and_then(|key| {
                let same =
                    |w: &(&str, Option<Key>)| w.1.as_ref().is_some_and(|k| k.blob == key.blob);
                wanted.iter().position(same)
            });
            match found {
                // Also drops a second copy, whose options could allow more.
                Some(i) if self.ensure == Ensure::Present && !placed[i] => {
                    placed[i] = true;
                    lines.push(wanted[i].0);
                }
                Some(_) => {}
                // Anything unknown goes too, as sshd might understand it.
                None if self.exact => {}
                None => lines.push(line),
            }
        }
        if self.ensure == Ensure::Present {
            let missing = wanted.iter().zip(&placed).filter(|(_, placed)| !**placed);
            lines.extend(missing.map(|((key, _), _)| *key));
        }
        lines.iter().map(|line| format!("{line}\n")).collect()
    }
}

fn clean(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| *c != Component::CurDir)
        .collect()
}

impl Resource for AuthorizedKey {
    const TYPE: &'static str = "AuthorizedKey";
    type Handle = AuthorizedKeyHandle;

    fn name(&self) -> String {
        let key = self.key.as_deref().and_then(parse);
        match key {
            Some(key) if key.comment.is_empty() => {
                format!("{}: {}", self.user, fingerprint(&key.blob))
            }
            Some(key) => format!("{}: {}", self.user, key.comment),
            None => self.user.clone(),
        }
    }

    fn keys(&self) -> Vec<String> {
        let target = self.target();
        self.declared()
            .filter_map(parse)
            .map(|key| format!("{target}: {}", fingerprint(&key.blob)))
            .collect()
    }

    fn exclusive(&self) -> Option<String> {
        self.exact.then(|| format!("{}: ", self.target()))
    }

    fn validate(&self) -> Result<()> {
        if self.user.is_empty() {
            bail!("user must not be empty");
        }
        if self.key.is_some() == self.keys.is_some() {
            bail!("set exactly one of key and keys");
        }
        if self.exact && self.ensure == Ensure::Absent {
            bail!("exact is not valid with ensure = \"absent\"");
        }
        let permissions = File {
            path: "/any".into(),
            owner: self.owner.clone(),
            group: self.group.clone(),
            mode: self.mode.clone(),
            ensure: match self.ensure {
                Ensure::Present => file::Ensure::Present,
                Ensure::Absent => file::Ensure::Absent,
            },
            ..File::default()
        };
        permissions.validate()?;
        if self.declared().next().is_none() && !self.exact {
            bail!("keys is empty; to remove every key, also set exact = true");
        }
        for (i, key) in self.declared().enumerate() {
            // Not quoted: it might be a private key.
            if key.contains(['\n', '\r']) || key.starts_with('#') || parse(key).is_none() {
                bail!(
                    "key {} is not a whole SSH public key, such as the one line in a .pub file",
                    i + 1
                );
            }
        }
        if let Some(path) = &self.path {
            if !path.is_absolute() {
                bail!("path must be absolute, got {path:?}");
            }
            if path.components().any(|c| c == Component::ParentDir) {
                bail!("path must not contain '..'");
            }
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let absent = self.ensure == Ensure::Absent;
        let user = self.user()?;
        if user.is_none() {
            // With a path, keys can be left behind when the user goes.
            if absent && self.path.is_none() {
                return Ok(vec![]);
            }
            if !absent && ctx.may_be_supplied() {
                return Ok(vec![Change::new("content", Value::Null, Value::Null)]);
            }
            if !absent {
                bail!("user {:?} does not exist", self.user);
            }
        }
        let (dir, mut file) = self.files(user.as_ref())?;
        let current = self.read(&file.path)?;
        let new = self.edited(current.as_deref().unwrap_or_default());
        if absent && new == current.unwrap_or_default() {
            return Ok(vec![]);
        }
        let mut changes = vec![];
        if let Some(dir) = dir {
            // Told apart from changes to the file.
            changes.extend(dir.check(ctx)?.into_iter().map(|c| c.of("~/.ssh")));
        }
        file.content = Some(new);
        changes.extend(file.check(ctx)?);
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<State> {
        let (dir, mut file) = self.files(self.user()?.as_ref())?;
        let (mut of_dir, of_file): (Vec<_>, Vec<_>) =
            changes.iter().cloned().partition(|c| c.item.is_some());
        if let Some(dir) = dir.filter(|_| !of_dir.is_empty()) {
            of_dir.iter_mut().for_each(|c| c.item = None);
            dir.apply(ctx, &of_dir)?;
        }
        let current = self.read(&file.path)?.unwrap_or_default();
        file.content = Some(self.edited(&current));
        file.apply(ctx, &of_file)
    }

    fn state(&self) -> Result<State> {
        let mut state = State::from_iter([("user".to_string(), json!(self.user))]);
        let path = match &self.path {
            Some(path) => Some(clean(path)),
            None => match self.user()? {
                Some(user) => Some(self.files(Some(&user))?.1.path),
                None => None,
            },
        };
        if let Some(path) = path {
            state.insert("path".into(), json!(path));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up key; `n` tells them apart.
    fn key(n: u8) -> String {
        let mut blob = vec![];
        for value in [&b"ssh-ed25519"[..], &[n; 32]] {
            blob.extend((value.len() as u32).to_be_bytes());
            blob.extend(value);
        }
        format!("ssh-ed25519 {}", STANDARD.encode(blob))
    }

    fn edit(parameters: Value, text: &str) -> Result<String> {
        let mut all = json!({ "user": "ann" });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), parameters) {
            all.extend(more);
        }
        let resource: AuthorizedKey = serde_json::from_value(all)?;
        resource.validate()?;
        let new = resource.edited(text);
        assert_eq!(resource.edited(&new), new);
        Ok(new)
    }

    #[test]
    fn adds_and_updates_keys() {
        let (a, b) = (key(1), key(2));
        let add = |text: &str| edit(json!({ "key": format!("{a} new\n") }), text).unwrap();
        assert_eq!(add(""), format!("{a} new\n"));
        assert_eq!(
            add(&format!("# x\n{b} b")),
            format!("# x\n{b} b\n{a} new\n")
        );
        // Another comment or other options, and a second copy.
        let old = format!("command=\"echo \\\"hi there\\\"\",no-pty {a} old\n{b}\n{a}\n");
        assert_eq!(add(&old), format!("{a} new\n{b}\n"));
        let limited = format!("from=\"10.0.0.0/8\" {a}");
        assert_eq!(
            edit(json!({ "key": limited }), &format!("{a}\n")).unwrap(),
            format!("{limited}\n")
        );
    }

    #[test]
    fn removes_keys() {
        let (a, b, c) = (key(1), key(2), key(3));
        let text = format!("# x\n{a} a\nodd line\n{b} b\n");
        let gone = json!({ "key": a, "ensure": "absent" });
        assert_eq!(
            edit(gone, &text).unwrap(),
            format!("# x\nodd line\n{b} b\n")
        );
        let exact = json!({ "keys": [b, c], "exact": true });
        assert_eq!(edit(exact, &text).unwrap(), format!("# x\n{b}\n{c}\n"));
        let none = json!({ "keys": [], "exact": true });
        assert_eq!(edit(none, &text).unwrap(), "# x\n");
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let a = key(1);
        let cut = &a[..a.len() - 8];
        for bad in [
            json!({}),
            json!({ "key": a, "keys": [a] }),
            json!({ "keys": [] }),
            json!({ "key": cut }),
            json!({ "key": a.replace("ssh-ed25519", "ssh-rsa") }),
            json!({ "key": format!("{a}\n{a}") }),
            json!({ "key": format!("#{a}") }),
            json!({ "key": "-----BEGIN OPENSSH PRIVATE KEY-----" }),
            json!({ "key": a, "path": "keys/ann" }),
            json!({ "key": a, "mode": "rw" }),
            json!({ "key": a, "mode": "0600", "ensure": "absent" }),
            json!({ "key": a, "ensure": "absent", "exact": true }),
        ] {
            assert!(edit(bad.clone(), "").is_err(), "{bad}");
        }
    }

    #[test]
    fn shows_the_usual_fingerprint() {
        let known =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g";
        let key = parse(known).unwrap();
        assert!(fingerprint(&key.blob).starts_with("SHA256:"));
        assert_eq!(fingerprint(&key.blob).len(), 50);
    }
}
