//! Encrypted values and files.
//!
//! Each data file has a key of its own, which everybody who may read the file can open: see [`access`]. `secrets.toml`
//! says who that is. The encryption is that of `age`, and nothing else is in there, so `age` itself can open it too.
//!
//! Keys are classic X25519, which `age` marks as deprecated in favor of post-quantum
//! ones. Those make each public key about 2,000 characters and each value about 2,400,
//! too long to keep in `secrets.toml` and data files by hand. Revisit this: secrets kept
//! in git could be recorded now and broken by a future quantum computer.
#![allow(deprecated)]

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::ops::Range;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use age::secrecy::ExposeSecret;
use age::x25519::{Identity, Recipient};
use anyhow::{Context as _, Result, anyhow, bail};
use regex::Regex;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::config;
use crate::luau::{Token, line, literal, tokens};
use crate::output;
use crate::project::{EXTENSION, files_below};

pub mod access;
pub mod names;

use access::{FileKey, State, Unlock};

/// Who can read the secrets of a project.
pub const SECRETS_FILE: &str = "secrets.toml";
/// What a new one begins with.
pub const NEW_SECRETS_FILE: &str = "\
# Safe to commit: this file holds no secrets, only public keys.
# It says who can read the secrets in this project.

# These can read every secret.
[admins]

# Who shares a file: hosts, patterns such as \"web*\", and tags such as \"@db\".
[files]

# Every host can read data/<its name>.cvl, data/<its name>/ and data/common.cvl.
[hosts]
";
/// Encrypted files end in this.
pub const ENCRYPTED_EXTENSION: &str = "age";

/// Who can read the secrets of a project. The commands of [`caravel secrets`](../guide/secrets.md) write it.
/// After a change by hand, run `caravel secrets rekey`.
///
/// ```toml
/// [admins]
/// blackbeard = "age1..."
///
/// [files]
/// "data/smtp.cvl" = ["mail1", "@db"]
///
/// [hosts]
/// db1 = "age1..."
/// mail1 = "age1..."
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Names and public keys that can read every secret of the project. A name is only a label, which shows whose key it is.
    #[serde(default)]
    pub admins: BTreeMap<String, String>,
    /// Who shares a file: names of hosts, patterns such as `"web*"`, and tags such as `"@db"` from `[tags]` in `Caravel.toml`. `*` stands for any
    /// text. Not needed for `data/<hostname>.cvl` and `data/<hostname>/`, which that host can read, nor for `data/common.cvl` and
    /// `data/common/`, which all hosts can read.
    #[serde(default)]
    pub files: BTreeMap<String, Vec<String>>,
    /// Short hostnames and public keys.
    #[serde(default)]
    pub hosts: BTreeMap<String, String>,
    /// `[tags]` in `Caravel.toml`.
    #[serde(skip)]
    pub tags: BTreeMap<String, Vec<String>>,
}

/// The name whose data all hosts can read, so no host can have it.
pub const COMMON: &str = "common";

/// Names and public keys.
pub type Readers = BTreeMap<String, String>;

impl Config {
    /// What a `secrets.toml` says.
    pub fn parse(text: &str, tags: BTreeMap<String, Vec<String>>) -> Result<Self> {
        let config: Self = toml::from_str(text)?;
        names::check(&config)?;
        Ok(Self { tags, ..config })
    }

    /// Who may read the secret file at `file` (relative to the base).
    pub fn readers(&self, file: &str) -> Result<Readers> {
        if self.admins.is_empty() {
            bail!("no admin in {SECRETS_FILE} yet. {FIRST_KEY}");
        }
        if !Path::new(file)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            bail!("{file:?} is not a path below the project");
        }
        let mut readers = self.admins.clone();
        // No name is in both lists, see `names`.
        let mut add = |host: &str| -> Result<()> {
            let key = self.hosts.get(host);
            let key = key.with_context(|| format!("{host:?} is not in [hosts]"))?;
            readers.insert(host.to_string(), key.clone());
            Ok(())
        };
        let owner = file.strip_prefix("data/").and_then(|rest| {
            let folder = rest.split_once('/').map(|(folder, _)| folder);
            folder.or_else(|| rest.strip_suffix(".cvl"))
        });
        match owner {
            Some(COMMON) => {
                for host in self.hosts.keys() {
                    add(host)?;
                }
            }
            Some(name) if self.hosts.contains_key(name) => add(name)?,
            _ => {}
        }
        for entry in self.files.get(file).into_iter().flatten() {
            for host in self.meant(entry)? {
                add(host)?;
            }
        }
        Ok(readers)
    }

    /// The hosts among `readers`, for a message. Admins can read every file, so naming them each time says nothing.
    pub fn hosts_in(&self, readers: &Readers) -> String {
        let hosts = readers
            .keys()
            .filter(|name| !self.admins.contains_key(*name));
        let hosts: Vec<_> = hosts.map(|name| output::plain(name, usize::MAX)).collect();
        match hosts.is_empty() {
            true => "admins only".to_string(),
            false => hosts.join(", "),
        }
    }

    /// What may be a mistake, and may also be for a host or a file that is not there yet. `files` are those with secrets.
    pub fn doubts(&self, base: &Path, files: &[String]) -> Vec<String> {
        let mut doubts = vec![];
        for (file, entries) in &self.files {
            if !base.join(file).exists() {
                doubts.push(format!(
                    "{file} is shared in [files] in {SECRETS_FILE}, but is not there"
                ));
            }
            for entry in entries {
                match self.meant(entry) {
                    Ok(hosts) if hosts.is_empty() => doubts.push(format!(
                        "no host has a key for {entry:?}, which shares {file}"
                    )),
                    // With secrets in the file, it is a mistake, which `problems` has.
                    Err(e) if !files.contains(file) => doubts.push(format!("{file}: {e:#}")),
                    _ => {}
                }
            }
        }
        for file in files {
            let readers = self.readers(file).map_or(0, |readers| readers.len());
            if readers == self.admins.len() && !self.files.contains_key(file) {
                doubts.push(nobody(file));
            }
        }
        doubts
    }

    /// The hosts that an entry of `[files]` means. There may be none with a key yet.
    pub fn meant<'a>(&'a self, entry: &'a str) -> Result<Vec<&'a str>> {
        let Some(tag) = entry.strip_prefix('@') else {
            return self.matching(entry);
        };
        let Some(hosts) = self.tags.get(tag) else {
            bail!("there is no tag {tag:?} in [tags] in Caravel.toml");
        };
        let mut found = vec![];
        for pattern in hosts {
            if pattern.starts_with('@') {
                bail!("the tag {tag:?} has {pattern:?}, but a tag can only have hosts");
            }
            found.extend(self.matching(pattern)?);
        }
        Ok(found)
    }

    fn matching(&self, pattern: &str) -> Result<Vec<&str>> {
        let pattern = regex::escape(pattern).replace(r"\*", ".*");
        let pattern = Regex::new(&format!("^{pattern}$"))?;
        let names = self.hosts.keys().map(String::as_str);
        Ok(names.filter(|name| pattern.is_match(name)).collect())
    }
}

/// How a project begins.
pub const FIRST_KEY: &str = "Make a key with `caravel secrets key create`, and add it with `caravel secrets admin add NAME KEY`";

pub fn nobody(file: &str) -> String {
    format!(
        "no host can read {file} yet: share it with `caravel secrets share`, or name it after a host"
    )
}

// --- keys --------------------------------------------------------------------

pub fn parse_recipient(name: &str, key: &str) -> Result<Recipient> {
    key.parse()
        .map_err(|e| anyhow!("{name:?} has an invalid public key: {e}"))
}

/// The keys in a key file, in the format `age-keygen` writes.
pub fn read_identities(path: &Path) -> Result<Vec<Identity>> {
    let read = || format!("reading {}", path.display());
    let text = fs::read_to_string(path).with_context(read)?;
    if fs::metadata(path).with_context(read)?.mode() & 0o004 != 0 {
        complain!(
            "{} every user can read the private key in {}, and so every secret it opens; run \
             `chmod 600` on it",
            output::warning(),
            path.display()
        );
    }
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.parse().map_err(|e| anyhow!("{}: {e}", path.display())))
        .collect()
}

/// Where this host keeps its private key.
pub fn host_key_file() -> Result<PathBuf> {
    Ok(config::read()?.key_file())
}

/// The private key in the user's home directory.
pub fn user_key_file() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".config/caravel/key.txt"))
}

/// Write a new keypair to `path`, which must not exist. Returns the public key.
pub fn generate_key_file(path: &Path) -> Result<String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let identity = Identity::generate();
    let public = identity.to_public().to_string();
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        // Everyone may read the settings and facts beside the key of a machine. The key itself is only for its owner.
        let mode = if path == Path::new(crate::config::KEY_FILE) {
            0o755
        } else {
            0o700
        };
        fs::DirBuilder::new()
            .recursive(true)
            .mode(mode)
            .create(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    writeln!(
        file,
        "# public key: {public}\n{}",
        identity.to_string().expose_secret()
    )?;
    Ok(public)
}

/// Every private key available. `explicit` replaces the default places.
pub fn identities(explicit: Option<&Path>) -> Result<Vec<Identity>> {
    if let Some(path) = explicit {
        return read_identities(path);
    }
    let mut found = vec![];
    let host = host_key_file()?;
    for path in user_key_file().iter().chain([&host]) {
        // A host key only root can read is simply not ours to use.
        let missing = |e: &anyhow::Error| {
            let kind = e.downcast_ref::<io::Error>().map(io::Error::kind);
            matches!(
                kind,
                Some(ErrorKind::NotFound | ErrorKind::PermissionDenied)
            )
        };
        match read_identities(path) {
            Ok(mut keys) => found.append(&mut keys),
            Err(e) if missing(&e) => {}
            Err(e) => return Err(e),
        }
    }
    if found.is_empty() {
        bail!(
            "no private key: make one with `caravel secrets key create`, or give --key-file \
             (looked in ~/.config/caravel/key.txt and {})",
            host.display()
        );
    }
    Ok(found)
}

/// The private keys to decrypt with, read when first needed.
pub struct Keys {
    file: Option<PathBuf>,
    loaded: OnceCell<Vec<Identity>>,
}

impl Keys {
    /// `file` replaces the default places.
    pub fn new(file: Option<PathBuf>) -> Self {
        Self {
            file,
            loaded: OnceCell::new(),
        }
    }

    fn get(&self) -> Result<&[Identity]> {
        if self.loaded.get().is_none() {
            let _ = self.loaded.set(identities(self.file.as_deref())?);
        }
        Ok(self.loaded.get().map_or(&[], Vec::as_slice))
    }

    /// The public halves.
    pub fn public(&self) -> Result<Vec<String>> {
        let keys = self.get()?.iter();
        Ok(keys.map(|k| k.to_public().to_string()).collect())
    }
}

// --- markers in code -----------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `caravel.secret("...")`: encrypted.
    Secret,
    /// `caravel.encrypt("...")`: waiting to be encrypted.
    Encrypt,
}

#[derive(Debug)]
pub struct Marker {
    pub kind: Kind,
    /// The whole call.
    pub span: Range<usize>,
    pub value: String,
}

/// Find the `caravel.secret` and `caravel.encrypt` calls outside comments and strings.
///
/// Any other use of the two is an error. Skipping one could leave a secret in plain text,
/// or encrypted for someone who should have lost access.
pub fn markers(code: &str) -> Result<Vec<Marker>> {
    let tokens = tokens(code)?;
    let word = |i: usize| match tokens.get(i) {
        Some((Token::Word, span)) => &code[span.clone()],
        _ => "",
    };
    let is = |i: usize, token: Token| tokens.get(i).is_some_and(|(t, _)| *t == token);
    let text = |i: usize| is(i, Token::Text).then(|| tokens[i].1.clone());

    let mut found = vec![];
    // `caravel` under another name, or indexed with a string.
    let mut alias = None;
    for i in 0..tokens.len() {
        if word(i) != "caravel" {
            continue;
        }
        let start = tokens[i].1.start;
        if !is(i + 1, Token::Symbol(b'.')) {
            // As a table key or field it is some other value.
            let other = is(i + 1, Token::Symbol(b'=')) || (i > 0 && is(i - 1, Token::Symbol(b'.')));
            if !other {
                alias.get_or_insert(start);
            }
            continue;
        }
        let kind = match word(i + 2) {
            "secret" => Kind::Secret,
            "encrypt" => Kind::Encrypt,
            _ => continue,
        };
        // name("text"), or name "text"
        let argument = if is(i + 3, Token::Symbol(b'(')) && is(i + 5, Token::Symbol(b')')) {
            text(i + 4).map(|span| (span, i + 5))
        } else {
            text(i + 3).map(|span| (span, i + 3))
        };
        let (span, last) = argument.with_context(|| {
            format!(
                "line {}: caravel.{} must be given one plain string, as in caravel.{1}(\"...\")",
                line(code, start),
                word(i + 2)
            )
        })?;
        found.push(Marker {
            kind,
            span: start..tokens[last].1.end,
            value: literal(&code[span]).with_context(|| format!("line {}", line(code, start)))?,
        });
    }
    if let Some(at) = alias {
        let named = |(token, span): &(Token, Range<usize>)| {
            let text = code[span.clone()].trim_matches(['"', '\'', '[', ']', '=']);
            matches!(token, Token::Word | Token::Text) && matches!(text, "secret" | "encrypt")
        };
        // The calls already found are not a sign of trouble.
        let hidden = tokens
            .iter()
            .any(|t| named(t) && !found.iter().any(|m| m.span.contains(&t.1.start)));
        if hidden {
            bail!(
                "line {}: `caravel` is used in a way that could hide a secret; write \
                 caravel.secret(\"...\") and caravel.encrypt(\"...\") in full",
                line(code, at)
            );
        }
    }
    Ok(found)
}

/// The least bytes of a secret that is masked. Anything shorter would be found by chance in much of the output.
pub const SHORTEST: usize = 4;

/// The code for an encrypted value.
pub fn secret_call(value: &str) -> String {
    format!("caravel.secret(\"{value}\")")
}

/// `value` as a Lua string literal.
pub fn quote(value: &str) -> String {
    if value.contains('\n') {
        let mut level = 0;
        while value.contains(&format!("]{}]", "=".repeat(level))) || value.ends_with(']') {
            level += 1;
            if level > 8 {
                break;
            }
        }
        let eq = "=".repeat(level);
        return format!("[{eq}[\n{value}]{eq}]");
    }
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\t', "\\t")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

/// Replace each marker with what `with` returns for it, keeping the rest of the code.
pub fn rewrite(code: &str, mut with: impl FnMut(&Marker) -> Result<String>) -> Result<String> {
    let mut out = String::new();
    let mut at = 0;
    for marker in markers(code)? {
        out += &code[at..marker.span.start];
        out += &with(&marker)?;
        at = marker.span.end;
    }
    out += &code[at..];
    Ok(out)
}

// --- the project -------------------------------------------------------------

fn is_encrypted_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == ENCRYPTED_EXTENSION)
}

/// The name of `path` in `secrets.toml`: relative to the base, with `/`.
pub fn name_of(base: &Path, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(base)
        .map_err(|_| anyhow!("{} is outside {}", path.display(), base.display()))?;
    Ok(relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/"))
}

/// The markers in a `.cvl` file.
pub fn file_markers(path: &Path) -> Result<Vec<Marker>> {
    let context = || path.display().to_string();
    markers(&fs::read_to_string(path).with_context(context)?).with_context(context)
}

/// Every file under `base` that holds, or is about to hold, something encrypted. One that only has the key for it counts too, as the next
/// value is encrypted for that.
pub fn secret_files(base: &Path) -> Result<Vec<String>> {
    let mut found = vec![];
    for path in files_below(base)? {
        if holds_secret(&path)? {
            found.push(name_of(base, &path)?);
        }
    }
    Ok(found)
}

fn holds_secret(path: &Path) -> Result<bool> {
    if path.is_symlink() {
        return Ok(false);
    }
    let code = path.extension().is_some_and(|e| e == EXTENSION);
    // One that is damaged has to be seen as well.
    let has_key = || -> Result<bool> {
        Ok(!matches!(
            Unlock::find(&fs::read_to_string(path)?),
            Ok(None)
        ))
    };
    Ok(is_encrypted_file(path) || code && (!file_markers(path)?.is_empty() || has_key()?))
}

/// A file that is for others than `config` says. What is wrong with a file is no reason to stop, and `lint` tells it.
pub fn out_of_date(base: &Path, config: &Config) -> Result<Option<String>> {
    for path in files_below(base)? {
        if !holds_secret(&path).unwrap_or(false) {
            continue;
        }
        let file = name_of(base, &path)?;
        if matches!(State::of(base, &file, config, config).step, Ok(Some(_))) {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

/// A file to replace.
pub struct Change {
    pub path: PathBuf,
    /// What the new contents were made from, or nothing if there was no file.
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}

/// The contents of a file, if there is one.
pub fn read_if_there(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Write all the files, or none. If one cannot be written, those before it are put back. Being
/// killed halfway leaves files that do not fit each other, which `lint` notices.
pub fn commit(changes: &[Change]) -> Result<()> {
    // Someone may have saved one of them while a question was waiting for its answer.
    for change in changes {
        if read_if_there(&change.path)? != change.before {
            bail!(
                "{} was changed in the meantime; nothing was written",
                change.path.display()
            );
        }
    }
    for (done, change) in changes.iter().enumerate() {
        let Err(error) = write_atomically(&change.path, &change.after) else {
            continue;
        };
        let mut left = vec![];
        for change in changes[..done].iter().rev() {
            let back = match &change.before {
                Some(before) => write_atomically(&change.path, before),
                None => fs::remove_file(&change.path).map_err(Into::into),
            };
            if back.is_err() {
                left.push(change.path.display().to_string());
            }
        }
        return Err(error.context(match left.is_empty() {
            true => "nothing was changed".to_string(),
            false => format!("could not put back {}", left.join(", ")),
        }));
    }
    Ok(())
}

/// Replace a file without ever leaving it half written, keeping its owner and permissions.
pub fn write_atomically(path: &Path, contents: &[u8]) -> Result<()> {
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    output::replace_file(path, contents, 0o644)
}

/// What is wrong with a project's secrets, found without any key. Empty if nothing.
pub fn problems(base: &Path, config: &Config) -> Result<Vec<String>> {
    let mut problems = vec![];
    for file in secret_files(base)? {
        let state = State::of(base, &file, config, config);
        if state.is_waiting {
            problems.push(format!(
                "{file} has a value that is not encrypted yet: run `caravel secrets encrypt`"
            ));
        }
        match state.step {
            Ok(None) => {}
            Ok(Some(_)) => problems.push(format!(
                "{file} can be read by others than {SECRETS_FILE} says: run `caravel secrets rekey`"
            )),
            Err(e) => problems.push(format!("{e:#}")),
        }
    }
    Ok(problems)
}

// --- during a run ------------------------------------------------------------

/// Decrypts for one run and remembers what it revealed, so output can be masked.
pub struct Session {
    base: PathBuf,
    keys: Keys,
    /// The `key` of each file that said `caravel.unlock`.
    locked: RefCell<BTreeMap<String, String>>,
    /// The keys of the files that were opened.
    files: RefCell<BTreeMap<String, Rc<FileKey>>>,
    revealed: RefCell<Vec<String>>,
    /// Secrets too short to mask. They still make a resource `sensitive`.
    short: RefCell<Vec<String>>,
}

/// What masked text is replaced with.
pub const MASK: &str = "(secret)";

impl Session {
    pub fn new(base: &Path, key_file: Option<PathBuf>) -> Rc<Self> {
        Rc::new(Self {
            base: base.to_path_buf(),
            keys: Keys::new(key_file),
            locked: RefCell::default(),
            files: RefCell::default(),
            revealed: RefCell::default(),
            short: RefCell::default(),
        })
    }

    /// Take the key of a data file, which is opened when one of its secrets is needed.
    pub fn unlock(&self, file: &str, key: String) {
        // A data file runs for each `require`.
        if self.locked.borrow().get(file) == Some(&key) {
            return;
        }
        self.files.borrow_mut().remove(file);
        self.locked.borrow_mut().insert(file.to_string(), key);
    }

    fn key_of(&self, file: &str) -> Result<Rc<FileKey>> {
        if let Some(key) = self.files.borrow().get(file) {
            return Ok(Rc::clone(key));
        }
        let locked = self.locked.borrow();
        let key = (locked.get(file)).with_context(|| access::no_unlock(file))?;
        let key = Rc::new(FileKey::open(&self.base, file, key, &self.keys)?);
        (self.files.borrow_mut()).insert(file.to_string(), Rc::clone(&key));
        Ok(key)
    }

    /// An inline value from `file`.
    pub fn value(&self, file: &str, value: &str) -> Result<String> {
        let plain = self.key_of(file)?.decrypt(file, value)?;
        self.reveal(&plain);
        Ok(plain)
    }

    /// The contents of an encrypted file.
    pub fn file(&self, path: &Path) -> Result<Vec<u8>> {
        let resolved = path
            .canonicalize()
            .with_context(|| format!("finding {}", path.display()))?;
        let name = name_of(&self.base, &resolved)?;
        let sealed = fs::read(&resolved)?;
        let plain = access::open(&self.base, &name, &sealed, &self.keys)?;
        if let Ok(text) = std::str::from_utf8(&plain) {
            self.reveal(text);
        }
        Ok(plain)
    }

    fn reveal(&self, plain: &str) {
        let whole = plain.trim();
        if !whole.is_empty() && whole.len() < SHORTEST {
            self.short.borrow_mut().push(whole.to_string());
        }
        let mut revealed = self.revealed.borrow_mut();
        // Lines too, so part of a multi-line secret is still masked. Very short text
        // would mask unrelated output.
        for part in std::iter::once(whole).chain(plain.lines().map(str::trim)) {
            if part.len() >= SHORTEST && !revealed.iter().any(|r| r == part) {
                revealed.push(part.to_string());
            }
        }
        // Longest first, so a secret containing another is masked whole.
        revealed.sort_by_key(|r| std::cmp::Reverse(r.len()));
    }

    /// Something made from a secret, such as its checksum. Only as a whole, as lines of a file with a
    /// secret in it are mostly ordinary.
    pub fn also_secret(&self, text: &str) {
        let text = text.trim();
        if text.len() < SHORTEST {
            return;
        }
        let mut revealed = self.revealed.borrow_mut();
        if !revealed.iter().any(|r| r == text) {
            revealed.push(text.to_string());
            revealed.sort_by_key(|r| std::cmp::Reverse(r.len()));
        }
    }

    /// A text from which secrets were masked, but which is still not for everyone. It is not masked itself.
    pub fn counts_as_secret(&self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.short.borrow_mut().push(text.to_string());
        }
    }

    /// What a command printed that got a secret: all of it, and each line, unless it is so short that it would
    /// hide ordinary words elsewhere.
    pub fn printed(&self, text: &str) {
        self.also_secret(text);
        for line in text
            .lines()
            .filter(|line| line.trim().len() >= 8)
            .take(1000)
        {
            self.also_secret(line);
        }
    }

    pub fn contains_secret(&self, text: &str) -> bool {
        let (long, short) = (self.revealed.borrow(), self.short.borrow());
        long.iter().chain(short.iter()).any(|r| text.contains(r))
    }

    pub fn mask(&self, text: &str) -> String {
        self.revealed
            .borrow()
            .iter()
            .fold(text.to_string(), |text, r| text.replace(r, MASK))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_rewrites_markers() {
        let code = r#"return {
  a = caravel.encrypt("pa\"ss"), -- caravel.encrypt("not this")
  b = caravel.secret( 'abc' ),
  c = caravel.encrypt([[
line one
line two]]),
  d = "caravel.encrypt('nor this')", --[[ caravel.encrypt("nor
  this") ]]
}"#;
        let found = markers(code).unwrap();
        let values: Vec<_> = found.iter().map(|m| (m.kind, m.value.as_str())).collect();
        assert_eq!(
            values,
            [
                (Kind::Encrypt, "pa\"ss"),
                (Kind::Secret, "abc"),
                (Kind::Encrypt, "line one\nline two"),
            ]
        );
        let out = rewrite(code, |m| Ok(format!("X({})", m.value.len()))).unwrap();
        assert!(
            out.contains("a = X(5),") && out.contains("b = X(3),"),
            "{out}"
        );
    }

    #[test]
    fn every_spelling_is_found() {
        for (code, value) in [
            (r#"x = { url = "a--b", p = caravel.encrypt("v") }"#, "v"),
            (r#"x = { url = 'it\'s --', p = caravel.encrypt("v") }"#, "v"),
            (r#"p = caravel.encrypt "v""#, "v"),
            ("p = caravel.encrypt[[v]]", "v"),
            ("p = caravel.encrypt([==[a]]b]==])", "a]]b"),
            ("p = caravel . --[[ why ]] encrypt\n('v')", "v"),
            ("p = `--{caravel.encrypt('v')}--`", "v"),
            ("p = `{ {a = `}`} } \\` {caravel.encrypt('v')}`", "v"),
            ("p = a -- [[\n+ caravel.encrypt('v')", "v"),
            ("p = \"one\\\n--two\" .. caravel.encrypt('v')", "v"),
            ("p = \"one\\z\n  --two\" .. caravel.encrypt('v')", "v"),
            ("p = t[t[1]] .. caravel.encrypt('v')", "v"),
            ("é = 'ü--' .. caravel.encrypt('v')", "v"),
        ] {
            let found = markers(code).unwrap_or_else(|e| panic!("{code}: {e:#}"));
            let values: Vec<_> = found.iter().map(|m| m.value.as_str()).collect();
            assert_eq!(values, [value], "{code}");
        }
    }

    #[test]
    fn what_cannot_be_understood_is_refused() {
        for code in [
            "p = caravel.encrypt(variable)",
            "p = caravel.encrypt('a' .. 'b')",
            "p = caravel.encrypt(('a'))",
            "p = caravel.encrypt(`a`)",
            "p = caravel.encrypt('a\\x41')",
            "p = caravel.encrypt()",
            "local e = caravel.encrypt; p = e('a')",
            "p = caravel['encrypt']('a')",
            "p = (caravel).encrypt('a')",
            "local c = caravel; p = c.encrypt('a')",
            "p = 'unfinished\n' .. caravel.encrypt('a')",
            "--[[ unfinished caravel.encrypt('a')",
        ] {
            assert!(markers(code).is_err(), "{code}");
        }
        for code in [
            "local c = caravel; c.core.File{ path = '/x' }",
            "local core = caravel.core; local x = data.secret",
            "-- caravel.encrypt(x)",
            "return { caravel = 1, secret = 2 }",
        ] {
            assert_eq!(markers(code).unwrap().len(), 0, "{code}");
        }
    }

    fn person() -> (Keys, String) {
        let identity = Identity::generate();
        let public = identity.to_public().to_string();
        let keys = Keys::new(None);
        let _ = keys.loaded.set(vec![identity]);
        (keys, public)
    }

    #[test]
    fn the_key_of_a_file_opens_only_for_its_readers() {
        let ((blackbeard, a), (web1, w), (eve, _)) = (person(), person(), person());
        let readers: Readers = [("blackbeard".into(), a), ("web1".into(), w)].into();
        let key = FileKey::generate();
        let call = key.unlock_for(&readers).unwrap();
        let value = key.encrypt("hunter2 é").unwrap();
        let unlock = Unlock::find(&call).unwrap().unwrap();
        let base = Path::new("/nowhere");
        for keys in [&blackbeard, &web1] {
            let opened = unlock.open(base, "data/x.cvl", keys).unwrap();
            assert_eq!(opened.decrypt("data/x.cvl", &value).unwrap(), "hunter2 é");
        }
        let no = unlock.open(base, "data/x.cvl", &eve).err().unwrap();
        assert!(no.to_string().contains("your key cannot open"), "{no}");
        let other = FileKey::generate().decrypt("data/x.cvl", &value);
        let other = other.unwrap_err().to_string();
        assert!(other.contains("the key of another file"), "{other}");
    }

    #[test]
    fn the_hash_is_about_the_keys_and_not_the_names() {
        let readers = |list: &[(&str, &str)]| -> Readers {
            let list = list.iter();
            list.map(|(name, key)| (name.to_string(), key.to_string()))
                .collect()
        };
        let hash = |list: &[(&str, &str)]| access::hash_of(&readers(list));
        let both = hash(&[("blackbeard", "age1a"), ("web1", "age1b")]);
        assert_eq!(both, hash(&[("a", "age1b"), ("b", "age1a")]));
        assert_ne!(both, hash(&[("blackbeard", "age1a")]));
        assert_ne!(both, hash(&[("blackbeard", "age1a"), ("web1", "age1c")]));
    }

    #[test]
    fn quoting_round_trips() {
        for value in [
            "plain",
            "q\"uo\\te",
            "tab\there",
            "two\nlines",
            "a]]\nb",
            "ends]\n]",
        ] {
            let code = format!("caravel.encrypt({})", quote(value));
            assert_eq!(markers(&code).unwrap()[0].value, value, "{code}");
        }
    }

    fn config(text: &str) -> Config {
        let mut table: toml::Table = toml::from_str(text).unwrap();
        let tags = table.remove("tags").map(|tags| tags.try_into().unwrap());
        Config {
            tags: tags.unwrap_or_default(),
            ..table.try_into().unwrap()
        }
    }

    fn names(config: &Config, file: &str) -> Result<String> {
        let readers = config.readers(file);
        readers.map(|r| r.into_keys().collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn who_can_read_what() {
        let config = config(
            r#"
            admins = { blackbeard = "k1" }
            hosts = { web1 = "k2", web2 = "k3", db1 = "k4" }
            files = { "data/smtp.cvl" = ["db1", "@web"], "data/web1.cvl" = ["db1"], "data/none.cvl" = ["@later"] }
            tags = { web = ["web*", "web1"], later = ["mail*"] }
            "#,
        );
        for (file, readers) in [
            ("data/web1.cvl", "blackbeard db1 web1"),
            ("data/web1/tls.key.age", "blackbeard web1"),
            ("data/smtp.cvl", "blackbeard db1 web1 web2"),
            ("data/common.cvl", "blackbeard db1 web1 web2"),
            ("data/common/ca.key.age", "blackbeard db1 web1 web2"),
            // Only for admins.
            ("data/none.cvl", "blackbeard"),
            ("data/other.cvl", "blackbeard"),
            ("data/web9/x.age", "blackbeard"),
            ("files/web1.cvl", "blackbeard"),
            ("data/web1.age", "blackbeard"),
        ] {
            assert_eq!(names(&config, file).unwrap(), readers, "{file}");
        }
        assert!(config.readers("data/web1/../db1.cvl").is_err());
        assert!(Config::default().readers("data/web1.cvl").is_err());
    }

    #[test]
    fn a_pattern_stands_for_several_hosts() {
        let readers = |entry: &str| {
            let config = config(&format!(
                r#"
                admins = {{ blackbeard = "k1" }}
                hosts = {{ web1 = "k2", web2 = "k3", db1 = "k4", "a.web" = "k5" }}
                files = {{ "data/x.cvl" = ["{entry}"] }}
                tags = {{ one = ["*1"], nested = ["@one"], web1 = ["db1"] }}
                "#
            ));
            names(&config, "data/x.cvl")
        };
        assert_eq!(readers("web*").unwrap(), "blackbeard web1 web2");
        assert_eq!(readers("*1").unwrap(), "blackbeard db1 web1");
        assert_eq!(readers("*").unwrap(), "a.web blackbeard db1 web1 web2");
        assert_eq!(readers("a.*b").unwrap(), "a.web blackbeard");
        assert_eq!(readers("@one").unwrap(), "blackbeard db1 web1");
        // A host and a tag can have the same name.
        assert_eq!(readers("web1").unwrap(), "blackbeard web1");
        assert_eq!(readers("@web1").unwrap(), "blackbeard db1");
        // A dot is only a dot, and a name with no star is only that name. It may be of a host that is still to come.
        for nobody in ["wbe*", "w.b*", "web", "web?"] {
            assert_eq!(readers(nobody).unwrap(), "blackbeard", "{nobody}");
        }
        for wrong in ["@web", "@o*", "@", "@nested"] {
            assert!(readers(wrong).is_err(), "{wrong}");
        }
        let none = config("admins = { blackbeard = \"k1\" }\nfiles = { \"data/x.cvl\" = [\"*\"] }");
        assert_eq!(names(&none, "data/x.cvl").unwrap(), "blackbeard");
    }
}
