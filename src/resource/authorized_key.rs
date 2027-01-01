//! Public keys that may log in over SSH.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use caravel_devkit::ssh_key::is_whole;
use caravel_protocol::keys;
use nix::unistd::{Group, User};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::common::{
    Ensure, OneOrMore, Owner, check_path, check_permissions, clean, find_user, owner_user,
};
use super::file::{self, File};
use super::package::Provider;
use super::{Asked, Context, Resource};
use crate::place::Place;
use crate::report::Change;

/// SSH public keys that may log in as a user.
///
/// Keys go in the user's own `~/.ssh/authorized_keys`, which is created if needed, along
/// with `~/.ssh`. Set `path` to keep them elsewhere, which sshd must be told about with
/// `AuthorizedKeysFile`. The file belongs to the user, who can change it, unless `owner`
/// says otherwise: with `owner = "root"` and a directory of root's, only root can.
///
/// Keys that are not declared are left alone unless `exact` is set. A declared key replaces
/// a line with the same key but other options or another comment, so a key is in the file only
/// once. The key of a certificate authority is the exception: with the option `cert-authority`, it can be there several
/// times with other options, such as other `principals`. So when you change those options, the old line stays,
/// unless `exact` is set or you remove it with `ensure = "absent"`.
///
/// sshd ignores the file if somebody else than the user or root owns it or a directory it is in, and if others
/// can write to one of those. It looks at the directories up to the home directory, or all of them if the file is
/// elsewhere. On Debian and Ubuntu, a group that only the user is in may write. Caravel warns if that is so. The warning does not apply if you set `StrictModes no`.
///
/// On Debian and Ubuntu, sshd also reads `~/.ssh/authorized_keys2`. With `exact` and without a `path`, Caravel deletes
/// that file, as the keys in it could log in too.
///
/// ```lua
/// caravel.core.AuthorizedKey{
///   user  = "blackbeard",
///   path  = "/etc/ssh/keys/blackbeard",
///   owner = "root",
///   key   = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g blackbeard@laptop",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct AuthorizedKey {
    /// User the keys log in as. Must exist, except to remove keys. If the user is gone and the
    /// home directory was kept, its keys are only removed if `path` is set.
    pub user: String,
    /// The key, as in a `.pub` file, or a list of several. Options such as `from="10.0.0.0/8"` can come first.
    pub key: OneOrMore,
    /// Absolute path of the file, instead of the one in the user's home directory. Its
    /// directory must exist.
    pub path: Option<PathBuf>,
    /// User who owns the file, and so can change it. Defaults to `user`.
    pub owner: Option<Owner>,
    /// Group of the file. Defaults to the user's own group, and is left alone if someone
    /// else is the `owner`.
    pub group: Option<Owner>,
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
#[derive(Serialize, JsonSchema)]
pub struct AuthorizedKeyHandle {
    /// The user as declared.
    user: String,
    /// The file that holds the keys; `nil` if the user does not exist and no path is set.
    path: Option<String>,
    /// All keys in the file, as they are there, also those that Caravel does not manage.
    keys: Asked<Vec<String>>,
}

/// One key of an authorized_keys file.
struct Key {
    /// The key itself, decoded.
    blob: Vec<u8>,
    /// The options of a certificate authority. One can have several lines, each for other people.
    authority: Option<Vec<u8>>,
    comment: String,
}

impl Key {
    /// Whether both are one key to Caravel.
    fn is(&self, other: &Self) -> bool {
        self.blob == other.blob && self.authority == other.authority
    }

    /// What tells it from other keys.
    fn id(&self) -> Vec<u8> {
        let mut id = self.blob.clone();
        id.extend(self.authority.iter().flatten());
        id
    }

    /// For people, and for telling declarations apart.
    fn shown(&self) -> String {
        let options = self.authority.as_ref();
        let options = options.map(|o| format!(" ({})", String::from_utf8_lossy(o)));
        format!("{}{}", fingerprint(&self.blob), options.unwrap_or_default())
    }
}

/// Whether nobody else is in the group, as with the one that `useradd` makes. The sshd of Debian lets such a group
/// write.
fn is_only_theirs(gid: u32, user: &User) -> Result<bool> {
    let group = Group::from_gid(gid.into())?;
    let passwd = fs::read("/etc/passwd").context("reading /etc/passwd")?;
    // The names of people in it can be Latin-1.
    let passwd = String::from_utf8_lossy(&passwd);
    let others = passwd.lines().any(|line| {
        let mut fields = line.split(':');
        fields.next() != Some(&user.name) && fields.nth(2) == Some(&gid.to_string())
    });
    Ok(user.gid.as_raw() == gid
        && !others
        && group.is_some_and(|g| g.mem.iter().all(|name| *name == user.name)))
}

/// Whether the options before a key say that it is that of a certificate authority.
fn is_authority(options: &[u8]) -> bool {
    let mut quoted = false;
    let mut before = 0;
    let mut parts = options.split(|&c| {
        if c == b'"' && before != b'\\' {
            quoted = !quoted;
        }
        before = c;
        c == b',' && !quoted
    });
    parts.any(|option| option.eq_ignore_ascii_case(b"cert-authority"))
}

/// Split off the first word, as sshd does. Quotes can hold spaces, as in `command="a b"`.
fn word(text: &[u8]) -> (&[u8], &[u8]) {
    let mut quoted = false;
    let mut before = 0;
    let end = text.iter().position(|&c| {
        let stop = !quoted && is_blank(c);
        // Whatever comes before the backslash.
        if c == b'"' && before != b'\\' {
            quoted = !quoted;
        }
        before = c;
        stop
    });
    let (first, rest) = text.split_at(end.unwrap_or(text.len()));
    let start = rest.iter().position(|c| !is_blank(*c));
    (first, &rest[start.unwrap_or(rest.len())..])
}

fn is_blank(c: u8) -> bool {
    c == b' ' || c == b'\t'
}

/// Read a line, with or without options before the key. It knows every form that sshd accepts, or a
/// key that has to go could stay.
fn parse(line: &[u8]) -> Option<Key> {
    let read = |text: &[u8]| {
        let (kind, rest) = word(text);
        let (encoded, comment) = word(rest);
        // sshd skips other white space in the middle of a key.
        let skipped = |c: &u8| matches!(c, b'\r' | 0x0b | 0x0c);
        let encoded: Vec<u8> = encoded.iter().copied().filter(|c| !skipped(c)).collect();
        let blob = STANDARD.decode(encoded).ok()?;
        is_whole(&blob, kind).then(|| Key {
            blob,
            authority: None,
            comment: String::from_utf8_lossy(comment.trim_ascii_end()).into_owned(),
        })
    };
    // For sshd, a line ends at a zero byte.
    let line = line.split(|c| *c == 0).next()?.trim_ascii();
    read(line).or_else(|| {
        let (options, rest) = word(line);
        let mut key = read(rest)?;
        key.authority = is_authority(options).then(|| options.to_vec());
        Some(key)
    })
}

/// The lines of a file, without their endings.
fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    text.split_inclusive(|c| *c == b'\n').map(|line| {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        line.strip_suffix(b"\r").unwrap_or(line)
    })
}

/// Whether a line, without the space around it, holds no key.
fn is_comment(line: &[u8]) -> bool {
    line.is_empty() || line.starts_with(b"#")
}

/// The keys in a file, whatever their options and comments, and lines that are not understood.
fn distinct(text: &[u8]) -> HashSet<Vec<u8>> {
    lines(text)
        .map(<[u8]>::trim_ascii)
        .filter(|line| !is_comment(line))
        .map(|line| parse(line).map_or_else(|| line.into(), |key| key.id()))
        .collect()
}

/// What is wrong with a declared key, which is not quoted, as it might be a private one.
fn problem(key: &str) -> Option<&'static str> {
    if keys::begun_in(key).is_some() {
        return Some(
            "is a private key; it has to be the public one, from the .pub file. \
             Replace this pair, as others may have seen it here",
        );
    }
    if key.contains(['\n', '\r']) {
        return Some("has several lines; give each key separately, in a list");
    }
    let odd = key.starts_with('#') || key.contains(|c: char| c.is_control() && c != '\t');
    (odd || parse(key.as_bytes()).is_none())
        .then_some("is not a whole SSH public key, such as the one line in a .pub file")
}

/// The path without links in its directories, as far as they exist.
fn real(path: &Path) -> PathBuf {
    for dir in path.ancestors().skip(1) {
        if let (Ok(found), Ok(rest)) = (dir.canonicalize(), path.strip_prefix(dir)) {
            return found.join(rest);
        }
    }
    path.to_path_buf()
}

/// As `ssh-keygen -l` shows it.
fn fingerprint(blob: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(blob)))
}

impl AuthorizedKey {
    fn declared(&self) -> impl Iterator<Item = &str> {
        self.key.all().iter().map(|k| k.trim())
    }

    /// Where the keys are, for people and for telling declarations apart.
    fn target(&self) -> String {
        match self.known_path() {
            Some(path) => real(&path).display().to_string(),
            None => format!("~{}/.ssh/authorized_keys", self.user),
        }
    }

    /// The path of the file, unless it is in the home of a user that does not exist yet.
    fn known_path(&self) -> Option<PathBuf> {
        match &self.path {
            Some(path) => Some(clean(path)),
            None => {
                let user = self.user().ok()??;
                Some(clean(&user.dir).join(".ssh/authorized_keys"))
            }
        }
    }

    fn user(&self) -> Result<Option<User>> {
        find_user(&self.user)
    }

    /// The file with the keys, if there is a user or a declared path.
    fn path_now(&self) -> Result<Option<PathBuf>> {
        if let Some(path) = &self.path {
            return Ok(Some(clean(path)));
        }
        let user = self.user()?;
        user.map(|user| Ok(self.files(Some(&user))?.1.path))
            .transpose()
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
        let own_group = Group::from_gid(user.gid)?.map(|g| Owner::from(g.name));
        let theirs = match &self.owner {
            Some(owner) => owner_user(owner)?.uid == user.uid,
            None => true,
        };
        let dir = dir.map(|path| File {
            path,
            ensure: file::Ensure::Directory,
            owner: Some(user.name.clone().into()),
            group: own_group.clone(),
            mode: Some("0700".into()),
            ..File::default()
        });
        file.owner = self
            .owner
            .clone()
            .or_else(|| Some(user.name.clone().into()));
        file.group = self.group.clone().or(own_group.filter(|_| theirs));
        // sshd reads it as the user.
        let mode = if theirs { "0600" } else { "0644" };
        file.mode = self.mode.clone().or_else(|| Some(mode.into()));
        Ok((dir, file))
    }

    /// The other file that sshd of Debian and Ubuntu reads, to be deleted.
    fn second(&self, file: &File) -> Option<File> {
        let path = file.path.with_file_name("authorized_keys2");
        (self.exact && self.path.is_none()).then(|| File::absent(path))
    }

    /// Warn if sshd will ignore the file because of a directory it is in.
    fn warn_of_directories(ctx: &Context, user: &User, file: &Path, managed: bool) -> Result<()> {
        // One in `~/.ssh` is about to get the owner and mode that it needs.
        let first = if managed { 2 } else { 1 };
        // As sshd does it, by the real path.
        let Some(dir) = file.ancestors().nth(first) else {
            return Ok(());
        };
        let Ok(dir) = dir.canonicalize() else {
            return Ok(());
        };
        let home = user.dir.canonicalize().ok();
        let debian = matches!(Provider::detect(), Ok(Provider::Apt));
        for dir in dir.ancestors() {
            let meta = fs::metadata(dir).with_context(|| format!("reading {}", dir.display()))?;
            let why = if meta.uid() != 0 && meta.uid() != user.uid.as_raw() {
                format!("belongs to {}", file::user_name(meta.uid()))
            } else if meta.mode() & 0o002 != 0
                || meta.mode() & 0o020 != 0 && !(debian && is_only_theirs(meta.gid(), user)?)
            {
                format!(
                    "can be changed by others, with mode {}",
                    file::mode_string(meta.mode())
                )
            } else if home.as_deref() == Some(dir) {
                break;
            } else {
                continue;
            };
            ctx.warn(format!(
                "sshd does not accept the keys in {}, as {} {why}",
                file.display(),
                dir.display()
            ));
            break;
        }
        Ok(())
    }

    /// What is in the file, which need not be UTF-8: a comment can be in Latin-1.
    fn read(path: &Path) -> Result<Vec<u8>> {
        let found = Place::find(path)?.read()?;
        Ok(found.map(|(_, bytes)| bytes).unwrap_or_default())
    }

    /// The file as it should be.
    fn edited(&self, current: &[u8]) -> Vec<u8> {
        let declared = self.declared().map(str::as_bytes);
        let wanted: Vec<(&[u8], Option<Key>)> = declared.map(|k| (k, parse(k))).collect();
        let mut placed = vec![false; wanted.len()];
        let mut kept: Vec<&[u8]> = vec![];
        let mut dropped = false;
        for line in lines(current) {
            let text = line.trim_ascii();
            if is_comment(text) {
                kept.push(line);
                continue;
            }
            let found = parse(text).and_then(|key| {
                let same = |w: &(&[u8], Option<Key>)| w.1.as_ref().is_some_and(|k| k.is(&key));
                wanted.iter().position(same)
            });
            match found {
                // Also drops a second copy, whose options could allow more.
                Some(i) if self.ensure == Ensure::Present && !placed[i] => {
                    placed[i] = true;
                    kept.push(wanted[i].0);
                }
                Some(_) => dropped = true,
                // Anything unknown goes too, as sshd might understand it.
                None if self.exact => {}
                None => kept.push(line),
            }
        }
        if self.ensure == Ensure::Absent && !dropped {
            return current.to_vec();
        }
        if self.ensure == Ensure::Present {
            let missing = wanted.iter().zip(&placed).filter(|(_, placed)| !**placed);
            kept.extend(missing.map(|((key, _), _)| *key));
        }
        let ended = kept.iter().flat_map(|line| [line, &b"\n"[..]]);
        ended.collect::<Vec<_>>().concat()
    }
}

impl Resource for AuthorizedKey {
    const TYPE: &'static str = "AuthorizedKey";
    const NAMED_BY: &'static [&'static str] = &["user", "path"];
    fn get_with() -> Option<Value> {
        Some(json!({ "key": [], "exact": true }))
    }
    type Handle = AuthorizedKeyHandle;

    fn name(&self) -> String {
        let key = match &self.key {
            OneOrMore::One(key) => parse(key.as_bytes()),
            OneOrMore::Several(_) => None,
        };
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
            .filter_map(|key| parse(key.as_bytes()))
            .map(|key| format!("{target}: {}", key.shown()))
            .collect()
    }

    fn exclusive(&self) -> Option<String> {
        self.exact.then(|| format!("{}: ", self.target()))
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => self.known_path().into_iter().collect(),
        }
    }

    fn validate(&self) -> Result<()> {
        if self.user.is_empty() {
            bail!("user must not be empty");
        }
        if self.exact && self.ensure == Ensure::Absent {
            bail!("exact is not valid with ensure = \"absent\"");
        }
        check_permissions(
            self.ensure,
            self.owner.as_ref(),
            self.group.as_ref(),
            self.mode.as_ref(),
        )?;
        if self.declared().next().is_none() && !self.exact {
            match self.ensure {
                Ensure::Absent => bail!("key is an empty list; list the keys to remove"),
                _ => bail!("key is an empty list; to remove every key, also set exact = true"),
            }
        }
        let mut seen = HashSet::new();
        for (i, key) in self.declared().enumerate() {
            if let Some(problem) = problem(key) {
                bail!("key {} {problem}", i + 1);
            }
            if !seen.insert(parse(key.as_bytes()).map(|key| key.id())) {
                bail!("key {} is in the list twice", i + 1);
            }
        }
        if let Some(path) = &self.path {
            check_path(path)?;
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
                let there = self.path.as_ref().is_some_and(|path| path.exists());
                let created = (!there).then(|| Change::new("ensure", "absent", "present"));
                let content = Change::new("content", Value::Null, Value::Null);
                return Ok(created.into_iter().chain([content]).collect());
            }
            if !absent {
                bail!("user {:?} does not exist", self.user);
            }
        }
        let (dir, mut file) = self.files(user.as_ref())?;
        let place = Place::find(&file.path)?;
        if !absent {
            ctx.files.claim(&place)?;
        }
        ctx.history.manages(&place, false);
        let old = Self::read(&file.path)?;
        let new = self.edited(&old);
        if absent && new == old {
            return Ok(vec![]);
        }
        let (had, has) = (distinct(&old), distinct(&new));
        let counts = [
            ("added", has.difference(&had).count()),
            ("removed", had.difference(&has).count()),
        ];
        let mut changes = vec![];
        if let Some(dir) = dir {
            // Told apart from changes to the file.
            changes.extend(dir.check(ctx)?.into_iter().map(|c| c.of("~/.ssh")));
        }
        if let Some(second) = self.second(&file) {
            changes.extend(second.check_as_item(ctx)?);
        }
        if let Some(user) = user.as_ref().filter(|_| !absent && !ctx.may_be_supplied()) {
            Self::warn_of_directories(ctx, user, &file.path, self.path.is_none())?;
        }
        file.bytes = Some(new);
        changes.extend(file.check(ctx)?);
        let counts = counts.into_iter().filter(|(_, n)| *n > 0);
        changes.extend(counts.map(|(what, n)| Change::new(what, Value::Null, n)));
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
        let (dir, mut file) = self.files(self.user()?.as_ref())?;
        let (of_items, mut of_file): (Vec<_>, Vec<_>) =
            changes.iter().cloned().partition(|c| c.item.is_some());
        let (mut of_dir, of_second): (Vec<_>, Vec<_>) =
            (of_items.into_iter()).partition(|c| c.item.as_deref() == Some("~/.ssh"));
        if let Some(second) = self.second(&file).filter(|_| !of_second.is_empty()) {
            second.converge(&ctx.quiet())?;
        }
        if let Some(dir) = dir.filter(|_| !of_dir.is_empty()) {
            of_dir.iter_mut().for_each(|c| c.item = None);
            dir.apply(ctx, &of_dir)?;
        }
        file.bytes = Some(self.edited(&Self::read(&file.path)?));
        if of_file.iter().any(|c| c.property == "owner") {
            // A new file, as the old owner could still have this one open for writing.
            of_file.push(Change::new("content", Value::Null, Value::Null));
        }
        file.apply(ctx, &of_file)
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        Ok(self.path_now()?.is_some_and(|path| path.exists()))
    }

    fn state(&self) -> Result<Self::Handle> {
        let path = self.path_now()?;
        Ok(AuthorizedKeyHandle {
            user: self.user.clone(),
            path: path.map(|path| path.display().to_string()),
            keys: Asked::default(),
        })
    }

    fn read(&self, _property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        let Some(path) = self.path_now()? else {
            return Ok(Value::Null);
        };
        let text = Self::read(&path)?;
        let keys = lines(&text).map(<[u8]>::trim_ascii);
        let keys = keys.filter(|line| !is_comment(line) && parse(line).is_some());
        let keys = keys.map(|line| Value::from(String::from_utf8_lossy(line)));
        Ok(keys.collect())
    }

    fn looks_at(&self) -> Vec<PathBuf> {
        self.path_now().ok().flatten().into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::common::example;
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
        let resource: AuthorizedKey = example(json!({ "user": "ann" }), parameters)?;
        let new = resource.edited(text.as_bytes());
        assert_eq!(resource.edited(&new), new);
        Ok(String::from_utf8(new)?)
    }

    #[test]
    fn an_authority_has_a_line_for_each_of_its_options() {
        let ca = |who: &str| format!("cert-authority,principals=\"{who}\" {}", key(1));
        let both = format!("{}\n{}\n", ca("a"), ca("b,c"));
        assert_eq!(
            edit(json!({ "key": ca("b,c") }), &format!("{}\n", ca("a"))).unwrap(),
            both
        );
        assert_eq!(
            edit(json!({ "key": ca("a"), "ensure": "absent" }), &both).unwrap(),
            format!("{}\n", ca("b,c"))
        );
        assert!(edit(json!({ "key": [ca("a"), ca("a")] }), "").is_err());
        assert!(!is_authority(b"command=\"a,cert-authority\",no-pty"));
        assert!(is_authority(b"no-pty,Cert-Authority"));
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
        let exact = json!({ "key": [b, c], "exact": true });
        assert_eq!(edit(exact, &text).unwrap(), format!("# x\n{b}\n{c}\n"));
        let none = json!({ "key": [], "exact": true });
        assert_eq!(edit(none, &text).unwrap(), "# x\n");
    }

    #[test]
    fn removes_a_key_in_every_form_that_sshd_accepts() {
        let a = key(1);
        let gone: AuthorizedKey = example(
            json!({ "user": "ann" }),
            json!({ "key": a, "ensure": "absent" }),
        )
        .unwrap();
        let (start, end) = a.split_at(30);
        for line in [
            format!("{start}\x0b\x0c\r{end} c"),
            format!("{a}\0x"),
            format!(r#"command="x \\" ",no-pty {a}"#),
            format!("\t {a}\r"),
        ] {
            assert_eq!(gone.edited(line.as_bytes()), b"", "{line:?}");
        }
        let latin = [a.as_bytes(), b" Jos\xe9\n# \xe9\n"].concat();
        assert_eq!(gone.edited(&latin), b"# \xe9\n");
        // Without the key, nothing changes, not even the end of the lines.
        let other = format!("{}\r\nodd", key(2));
        assert_eq!(gone.edited(other.as_bytes()), other.as_bytes());
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let a = key(1);
        let cut = &a[..a.len() - 8];
        for bad in [
            json!({}),
            json!({ "key": [] }),
            json!({ "key": cut }),
            json!({ "key": "ssh-rsa AAAAB3NzaC1yc2EAAAADAQAB" }),
            json!({ "key": [a, format!("no-pty {a} again")] }),
            json!({ "key": [], "ensure": "absent" }),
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
        let key = parse(known.as_bytes()).unwrap();
        // From `ssh-keygen -l`.
        assert_eq!(
            fingerprint(&key.blob),
            "SHA256:mKqU+0K8OhKmA8bBQi9Rz0Q5l7/g160hIP+rJYSTNj4"
        );
    }
}
