//! Encrypted values and files.
//!
//! Each value or file is encrypted with `age` directly to the people and hosts that
//! `Caravel.toml` says may read it, so that file alone decides who gets access. The name
//! of the file a value belongs to is encrypted with it: someone who can change the
//! repository cannot move one host's secret into another's file and have an admin
//! encrypt it again for the wrong host.
//!
//! `secrets.lock` only notes who each file was last encrypted for, so that `validate` and
//! `sync` can tell, without a key, what is out of date. Nothing is encrypted to what it
//! says: a forged lock can hide work from `sync`, but cannot give anyone access.
//!
//! Keys are classic X25519, which `age` marks as deprecated in favour of post-quantum
//! ones. Those make each public key about 2,000 characters and each value about 2,400,
//! too long to keep in `Caravel.toml` and data files by hand. Revisit this: secrets kept
//! in git could be recorded now and broken by a future quantum computer.
#![allow(deprecated)]

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read as _, Write as _};
use std::ops::Range;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use age::DecryptError;
use age::secrecy::ExposeSecret;
use age::x25519::{Identity, Recipient};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::output;

pub const LOCK_FILE: &str = "secrets.lock";
/// Where a host keeps its private key.
pub const HOST_KEY_FILE: &str = "/etc/caravel/key.txt";
/// Encrypted files end in this.
pub const ENCRYPTED_EXTENSION: &str = "age";

/// The `[secrets]` part of `Caravel.toml`.
#[derive(Deserialize, JsonSchema, Debug, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Names and public keys of the people who can read every secret.
    #[serde(default)]
    pub admins: BTreeMap<String, String>,
    /// Short hostnames and public keys. A host can read `data/<hostname>.cvl` and
    /// everything under `data/<hostname>/`.
    #[serde(default)]
    pub hosts: BTreeMap<String, String>,
    /// Other secret files, each with the hosts that can read it. `*` stands for any text, so
    /// `"web*"` is every host whose name starts with `web`, and `"*"` is every host.
    #[serde(default)]
    pub shared: BTreeMap<String, Vec<String>>,
    /// Private key to use instead of the default places, relative to the base.
    pub key_file: Option<PathBuf>,
}

/// Names and public keys.
pub type Readers = BTreeMap<String, String>;

impl Config {
    /// Who may read the secret file at `file` (relative to the base).
    pub fn readers(&self, file: &str) -> Result<Readers> {
        if self.admins.is_empty() {
            bail!("no [secrets.admins] in Caravel.toml; run `caravel secrets init`");
        }
        // Names also come from the lock, and `sync` rewrites the files they lead to.
        if !Path::new(file)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            bail!("{file:?} is not a path below the project");
        }
        let mut readers = self.admins.clone();
        let mut add = |host: &str| -> Result<()> {
            let key = self
                .hosts
                .get(host)
                .with_context(|| format!("{host:?} is not in [secrets.hosts]"))?;
            if readers
                .insert(host.to_string(), key.clone())
                .is_some_and(|old| &old != key)
            {
                bail!("{host:?} is both an admin and a host, with different keys");
            }
            Ok(())
        };
        let owner = file.strip_prefix("data/").and_then(|rest| {
            let name = rest
                .split_once('/')
                .map(|(dir, _)| dir)
                .or_else(|| rest.strip_suffix(".cvl"))?;
            self.hosts.contains_key(name).then_some(name)
        });
        let shared = self.shared.get(file);
        if owner.is_none() && shared.is_none() {
            bail!(
                "nothing says who can read {file}: name it data/<host>.cvl or list it in \
                 [secrets.shared] (delete it if its host is gone)"
            );
        }
        if let Some(host) = owner {
            add(host)?;
        }
        for host in shared.into_iter().flatten() {
            for host in self.matching(host)? {
                add(host)?;
            }
        }
        Ok(readers)
    }

    /// The hosts that an entry of a shared file means.
    fn matching<'a>(&'a self, entry: &'a str) -> Result<Vec<&'a str>> {
        if !entry.contains('*') {
            return Ok(vec![entry]);
        }
        let pattern = regex::escape(entry).replace(r"\*", ".*");
        let pattern = Regex::new(&format!("^{pattern}$"))?;
        let names = self.hosts.keys().map(String::as_str);
        let found: Vec<&str> = names.filter(|name| pattern.is_match(name)).collect();
        // A new project may have no hosts yet, but "wbe*" is a mistake.
        if found.is_empty() && entry != "*" {
            bail!("no host in [secrets.hosts] matches {entry:?}");
        }
        Ok(found)
    }
}

/// Who each secret file was last encrypted for.
pub type Lock = BTreeMap<String, Readers>;

pub fn read_lock(base: &Path) -> Result<Lock> {
    let path = base.join(LOCK_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Lock::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let table: toml::Table = toml::from_str(&text).with_context(|| {
        format!(
            "reading {}; after a merge conflict, delete it and run `caravel secrets sync`",
            path.display()
        )
    })?;
    if table.values().any(|entry| {
        ["private", "readers"]
            .iter()
            .all(|k| entry.get(k).is_some())
    }) {
        bail!(
            "{} was made by an older Caravel, whose secrets this one cannot read; delete it \
             and enter the values again with `caravel secrets edit`",
            path.display()
        );
    }
    table
        .try_into()
        .with_context(|| format!("reading {}", path.display()))
}

fn lock_text(lock: &Lock) -> Result<String> {
    Ok(format!(
        "# Written by caravel; do not edit. See `caravel secrets sync`.\n\n{}",
        toml::to_string(lock)?
    ))
}

// --- keys --------------------------------------------------------------------

pub fn parse_recipient(name: &str, key: &str) -> Result<Recipient> {
    key.parse()
        .map_err(|e| anyhow!("{name:?} has an invalid public key: {e}"))
}

/// The keys in a key file, in the format `age-keygen` writes.
pub fn read_identities(path: &Path) -> Result<Vec<Identity>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.parse().map_err(|e| anyhow!("{}: {e}", path.display())))
        .collect()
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
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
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
    for path in user_key_file()
        .into_iter()
        .chain([PathBuf::from(HOST_KEY_FILE)])
    {
        // A host key only root can read is simply not ours to use.
        if let Ok(mut keys) = read_identities(&path) {
            found.append(&mut keys);
        }
    }
    if found.is_empty() {
        bail!(
            "no private key: make one with `caravel secrets keygen`, or give --key-file \
             (looked in ~/.config/caravel/key.txt and {HOST_KEY_FILE})"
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
}

// --- encryption --------------------------------------------------------------

/// Comes before the file name and the secret inside everything encrypted.
const HEADER: &[u8] = b"caravel-secret-1\0";

/// Encrypt `plaintext` for `readers`, as a secret that belongs to `file`.
pub fn encrypt_bytes(file: &str, readers: &Readers, plaintext: &[u8]) -> Result<Vec<u8>> {
    let recipients = readers
        .iter()
        .map(|(name, key)| Ok((key, parse_recipient(name, key)?)))
        // By key, as an admin and a host may share one.
        .collect::<Result<BTreeMap<_, _>>>()?;
    let encryptor =
        age::Encryptor::with_recipients(recipients.values().map(|r| r as &dyn age::Recipient))?;
    let mut out = vec![];
    let mut writer = encryptor.wrap_output(&mut out)?;
    writer.write_all(HEADER)?;
    writer.write_all(file.as_bytes())?;
    writer.write_all(b"\0")?;
    writer.write_all(plaintext)?;
    writer.finish()?;
    Ok(out)
}

/// Decrypt a secret found in `file`, refusing one that was encrypted for another file.
pub fn decrypt_bytes(file: &str, keys: &Keys, ciphertext: &[u8]) -> Result<Vec<u8>> {
    let decryptor = age::Decryptor::new(ciphertext)
        .with_context(|| format!("{file} holds something that is not an encrypted secret"))?;
    let identities = keys.get()?;
    let mut reader = decryptor
        .decrypt(identities.iter().map(|i| i as &dyn age::Identity))
        .map_err(|e| match e {
            DecryptError::NoMatchingKeys => anyhow!(
                "your key cannot open {file}; if Caravel.toml says it should, an admin needs \
                 to run `caravel secrets sync`"
            ),
            e => anyhow!("{file} holds a damaged secret: {e}"),
        })?;
    let mut plain = vec![];
    reader
        .read_to_end(&mut plain)
        .with_context(|| format!("{file} holds a damaged secret"))?;
    let (name, secret) = plain
        .strip_prefix(HEADER)
        .and_then(|rest| {
            let end = rest.iter().position(|b| *b == 0)?;
            Some((&rest[..end], &rest[end + 1..]))
        })
        .with_context(|| format!("{file} holds a secret that Caravel did not make"))?;
    if name != file.as_bytes() {
        bail!(
            "{file} holds a secret that was encrypted for {:?}. If you moved it, enter it \
             again; if you did not, someone may be trying to give it to the wrong host",
            String::from_utf8_lossy(name)
        );
    }
    Ok(secret.to_vec())
}

/// An inline value, ready to put inside `caravel.secret("...")`.
pub fn encrypt_value(file: &str, readers: &Readers, plaintext: &str) -> Result<String> {
    Ok(STANDARD.encode(encrypt_bytes(file, readers, plaintext.as_bytes())?))
}

pub fn decrypt_value(file: &str, keys: &Keys, value: &str) -> Result<String> {
    let bytes = STANDARD
        .decode(value)
        .with_context(|| format!("{file} holds something that is not an encrypted value"))?;
    String::from_utf8(decrypt_bytes(file, keys, &bytes)?).context("the value is not text")
}

/// How many keys can open something, from its unencrypted age header.
fn count_recipients(ciphertext: &[u8]) -> usize {
    ciphertext
        .split(|b| *b == b'\n')
        .take_while(|line| !line.starts_with(b"---"))
        .filter(|line| line.starts_with(b"-> X25519 "))
        .count()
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

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    /// A name, keyword or number.
    Word,
    /// A complete `"..."`, `'...'` or `[[...]]`.
    Text,
    /// Any other character, and the edges of the text in a `` `...` `` string.
    Symbol(u8),
}

/// Split Luau code into tokens, leaving out spaces and comments. This knows just enough of
/// the language to be sure what is code and what is a string or a comment.
fn tokens(code: &str) -> Result<Vec<(Token, Range<usize>)>> {
    let bytes = code.as_bytes();
    let unfinished = |what: &str, at: usize| anyhow!("line {}: unfinished {what}", line(code, at));
    let mut found = vec![];
    // For each `{` still open: whether it is in a `...` string, which its `}` resumes.
    let mut braces: Vec<bool> = vec![];
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let byte = bytes[at];
        let mut in_template = false;
        let token = match byte {
            _ if byte.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'-' if bytes.get(at + 1) == Some(&b'-') => {
                at = match long_bracket(&code[at + 2..]) {
                    Some(length) => at + 2 + length.ok_or_else(|| unfinished("comment", start))?,
                    None => code[at..].find('\n').map_or(code.len(), |i| at + i),
                };
                continue;
            }
            b'"' | b'\'' => {
                at += 1;
                loop {
                    match bytes.get(at) {
                        Some(b'\\') if code[at..].starts_with("\\z") => {
                            at += 2;
                            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                                at += 1;
                            }
                        }
                        Some(b'\\') if code[at..].starts_with("\\\r\n") => at += 3,
                        Some(b'\\') => at += 2,
                        Some(b) if *b == byte => break,
                        None | Some(b'\n') => return Err(unfinished("string", start)),
                        Some(_) => at += 1,
                    }
                }
                at += 1;
                Token::Text
            }
            b'[' if let Some(length) = long_bracket(&code[at..]) => {
                at += length.ok_or_else(|| unfinished("[[ ]]", start))?;
                Token::Text
            }
            _ if is_word(byte) => {
                while bytes.get(at).is_some_and(|b| is_word(*b)) {
                    at += 1;
                }
                Token::Word
            }
            _ => {
                at += 1;
                match byte {
                    b'`' => in_template = true,
                    b'{' => braces.push(false),
                    b'}' => in_template = braces.pop() == Some(true),
                    _ => {}
                }
                Token::Symbol(byte)
            }
        };
        found.push((token, start..at));
        // The text of a `...` string, up to its end or the next `{`.
        while in_template {
            match bytes.get(at) {
                Some(b'\\') => at += 2,
                Some(b @ (b'`' | b'{')) => {
                    if *b == b'{' {
                        braces.push(true);
                    }
                    found.push((Token::Symbol(*b), at..at + 1));
                    at += 1;
                    in_template = false;
                }
                Some(_) => at += 1,
                None => return Err(unfinished("` string", start)),
            }
        }
    }
    Ok(found)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// The length of the `[[...]]` or `[=[...]=]` at the start of `s`: `None` if there is
/// none, `Some(None)` if it never ends.
fn long_bracket(s: &str) -> Option<Option<usize>> {
    let rest = s.strip_prefix('[')?;
    let level = rest.len() - rest.trim_start_matches('=').len();
    let body = rest[level..].strip_prefix('[')?;
    let close = format!("]{}]", "=".repeat(level));
    Some(
        body.find(&close)
            .map(|end| s.len() - body.len() + end + close.len()),
    )
}

/// The line number of a position in `code`.
fn line(code: &str, at: usize) -> usize {
    code[..at].matches('\n').count() + 1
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

/// The value of a Lua string literal.
fn literal(text: &str) -> Result<String> {
    if let Some(length) = long_bracket(text) {
        length.context("unfinished [[ ]]")?;
        let level = text[1..].len() - text[1..].trim_start_matches('=').len();
        let body = &text[level + 2..text.len() - level - 2];
        // As in Lua, a newline straight after the opening bracket is not part of it.
        return Ok(body.strip_prefix('\n').unwrap_or(body).to_string());
    }
    let mut value = String::new();
    let mut chars = text[1..text.len() - 1].chars();
    while let Some(c) = chars.next() {
        value.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(c @ ('\\' | '"' | '\'')) => c,
                _ => bail!("unsupported escape in a secret; use [[ ]] instead"),
            },
            c => c,
        });
    }
    Ok(value)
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

/// The name of `path` in `Caravel.toml` and the lock: relative to the base, with `/`.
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

/// Every file under `base` that holds, or is about to hold, something encrypted.
pub fn secret_files(base: &Path) -> Result<Vec<String>> {
    let mut found = vec![];
    let mut folders = vec![base.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in
            fs::read_dir(&folder).with_context(|| format!("listing {}", folder.display()))?
        {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            let secret = kind.is_file()
                && (is_encrypted_file(&path)
                    || (path.extension().is_some_and(|e| e == "cvl")
                        && !file_markers(&path)?.is_empty()));
            if secret {
                found.push(name_of(base, &path)?);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Whether any secret in `path` is encrypted for a different number of keys than
/// `readers` has. Merging one person's new value with another's change of readers does
/// that without touching the lock.
fn stale(path: &Path, readers: &Readers) -> Result<bool> {
    let keys: BTreeSet<&String> = readers.values().collect();
    if !path.exists() {
        return Ok(false);
    }
    if is_encrypted_file(path) {
        return Ok(count_recipients(&fs::read(path)?) != keys.len());
    }
    Ok(file_markers(path)?.iter().any(|m| {
        // Something that is not base64 is reported when it is decrypted.
        m.kind == Kind::Secret
            && STANDARD
                .decode(&m.value)
                .is_ok_and(|bytes| count_recipients(&bytes) != keys.len())
    }))
}

/// What `sync` will do to one file.
#[derive(Debug)]
pub struct Step {
    pub file: String,
    /// Readers gaining access, with their keys.
    pub added: Readers,
    /// Names losing access.
    pub removed: Vec<String>,
    /// Everyone who will be able to read it.
    pub readers: Readers,
    /// The file no longer exists, so it is dropped from the lock.
    pub gone: bool,
}

/// What it would take for `file` to be readable by exactly the readers it should have, if
/// anything.
pub fn step_for(base: &Path, lock: &Lock, config: &Config, file: &str) -> Result<Option<Step>> {
    let wanted = config.readers(file)?;
    let have = lock.get(file).cloned().unwrap_or_default();
    let added: Readers = wanted
        .iter()
        .filter(|(name, key)| have.get(*name) != Some(key))
        .map(|(name, key)| (name.clone(), key.clone()))
        .collect();
    let removed: Vec<String> = have
        .iter()
        .filter(|(name, key)| wanted.get(*name) != Some(key))
        .map(|(name, _)| name.clone())
        .collect();
    let changed = !added.is_empty() || !removed.is_empty() || stale(&base.join(file), &wanted)?;
    Ok(changed.then(|| Step {
        file: file.to_string(),
        added,
        removed,
        readers: wanted,
        gone: false,
    }))
}

/// Compare `secrets.lock` with what `Caravel.toml` asks for. Needs no key.
pub fn plan(base: &Path, config: &Config) -> Result<Vec<Step>> {
    let lock = read_lock(base)?;
    let mut files = secret_files(base)?;
    // A file may be in the lock before it has any value pasted into it.
    files.extend(lock.keys().filter(|f| base.join(f).exists()).cloned());
    files.sort();
    files.dedup();
    let mut steps = vec![];
    for file in &files {
        steps.extend(step_for(base, &lock, config, file)?);
    }
    for (file, readers) in &lock {
        if !files.contains(file) {
            steps.push(Step {
                file: file.clone(),
                added: Readers::new(),
                removed: readers.keys().cloned().collect(),
                readers: Readers::new(),
                gone: true,
            });
        }
    }
    Ok(steps)
}

/// Carry out a plan: encrypt each file again for its readers. Everything is worked out
/// before anything is written.
pub fn sync(base: &Path, steps: &[Step], keys: &Keys) -> Result<()> {
    let mut lock = read_lock(base)?;
    let mut writes: Vec<(PathBuf, Vec<u8>)> = vec![];
    for step in steps {
        if step.gone {
            lock.remove(&step.file);
            continue;
        }
        let path = base.join(&step.file);
        if path.exists() {
            writes.push((path.clone(), reencrypt(&path, step, keys)?));
        }
        lock.insert(step.file.clone(), step.readers.clone());
    }
    writes.push((base.join(LOCK_FILE), lock_text(&lock)?.into_bytes()));
    for (path, contents) in writes {
        write_atomically(&path, &contents)?;
    }
    Ok(())
}

fn reencrypt(path: &Path, step: &Step, keys: &Keys) -> Result<Vec<u8>> {
    let (file, readers) = (&step.file, &step.readers);
    if is_encrypted_file(path) {
        return encrypt_bytes(file, readers, &decrypt_bytes(file, keys, &fs::read(path)?)?);
    }
    let code = fs::read_to_string(path)?;
    let code = rewrite(&code, |marker| {
        Ok(match marker.kind {
            Kind::Encrypt => code[marker.span.clone()].to_string(),
            Kind::Secret => {
                let plain = decrypt_value(file, keys, &marker.value)?;
                format!(
                    "caravel.secret(\"{}\")",
                    encrypt_value(file, readers, &plain)?
                )
            }
        })
    })?;
    Ok(code.into_bytes())
}

/// Replace a file without ever leaving it half written, keeping its permissions.
pub fn write_atomically(path: &Path, contents: &[u8]) -> Result<()> {
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let mode = fs::metadata(path).map_or(0o644, |m| m.mode() & 0o7777);
    output::write_file(path, contents, mode)
}

/// What is wrong with a project's secrets, found without any key. Empty if nothing.
pub fn problems(base: &Path, config: &Config) -> Result<Vec<String>> {
    let mut problems = vec![];
    for file in secret_files(base)? {
        let path = base.join(&file);
        if !is_encrypted_file(&path) && file_markers(&path)?.iter().any(|m| m.kind == Kind::Encrypt)
        {
            problems.push(format!(
                "{file} has a value that is not encrypted yet: run `caravel secrets encrypt`"
            ));
        }
    }
    for step in plan(base, config)? {
        problems.push(format!(
            "{LOCK_FILE} is out of date for {}: run `caravel secrets sync`",
            step.file
        ));
    }
    Ok(problems)
}

// --- during a run ------------------------------------------------------------

/// Decrypts for one run and remembers what it revealed, so output can be masked.
pub struct Session {
    base: PathBuf,
    keys: Keys,
    revealed: RefCell<Vec<String>>,
    /// Secrets too short to mask. They still make a resource `sensitive`.
    short: RefCell<Vec<String>>,
}

/// What masked text is replaced with.
pub const MASK: &str = "(secret)";

impl Session {
    pub fn new(base: &Path, config: &Config, key_file: Option<PathBuf>) -> Rc<Self> {
        let key_file = key_file.or_else(|| config.key_file.as_ref().map(|p| base.join(p)));
        Rc::new(Self {
            base: base.to_path_buf(),
            keys: Keys::new(key_file),
            revealed: RefCell::default(),
            short: RefCell::default(),
        })
    }

    /// An inline value from `file`.
    pub fn value(&self, file: &str, value: &str) -> Result<String> {
        let plain = decrypt_value(file, &self.keys, value)?;
        self.reveal(&plain);
        Ok(plain)
    }

    /// The contents of an encrypted file.
    pub fn file(&self, path: &Path) -> Result<Vec<u8>> {
        let resolved = path
            .canonicalize()
            .with_context(|| format!("finding {}", path.display()))?;
        let name = name_of(&self.base, &resolved)?;
        let plain = decrypt_bytes(&name, &self.keys, &fs::read(&resolved)?)?;
        if let Ok(text) = std::str::from_utf8(&plain) {
            self.reveal(text);
        }
        Ok(plain)
    }

    fn reveal(&self, plain: &str) {
        let whole = plain.trim();
        if !whole.is_empty() && whole.len() < 4 {
            self.short.borrow_mut().push(whole.to_string());
        }
        let mut revealed = self.revealed.borrow_mut();
        // Lines too, so part of a multi-line secret is still masked. Very short text
        // would mask unrelated output.
        for part in std::iter::once(whole).chain(plain.lines().map(str::trim)) {
            if part.len() >= 4 && !revealed.iter().any(|r| r == part) {
                revealed.push(part.to_string());
            }
        }
        // Longest first, so a secret containing another is masked whole.
        revealed.sort_by_key(|r| std::cmp::Reverse(r.len()));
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

    #[test]
    fn a_secret_opens_only_for_its_readers_and_in_its_file() {
        let (ann, bob, eve) = (
            Identity::generate(),
            Identity::generate(),
            Identity::generate(),
        );
        let readers: Readers = [("ann", &ann), ("bob", &bob), ("also-bob", &bob)]
            .into_iter()
            .map(|(name, key)| (name.to_string(), key.to_public().to_string()))
            .collect();
        let sealed = encrypt_bytes("data/a.cvl", &readers, b"x\0y").unwrap();
        assert_eq!(count_recipients(&sealed), 2);
        let open = |file: &str, key: &Identity| {
            let keys = Keys::new(None);
            let _ = keys.loaded.set(vec![key.clone()]);
            decrypt_bytes(file, &keys, &sealed).map_err(|e| e.to_string())
        };
        assert_eq!(open("data/a.cvl", &ann).unwrap(), b"x\0y");
        assert_eq!(open("data/a.cvl", &bob).unwrap(), b"x\0y");
        assert!(
            open("data/a.cvl", &eve)
                .unwrap_err()
                .contains("cannot open")
        );
        assert!(open("data/b.cvl", &ann).unwrap_err().contains("data/a.cvl"));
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

    #[test]
    fn who_can_read_what() {
        let config: Config = toml::from_str(
            r#"
            admins = { lucas = "k1" }
            hosts = { web1 = "k2", db1 = "k3" }
            shared = { "data/smtp.cvl" = ["web1", "db1"] }
            "#,
        )
        .unwrap();
        let names = |file: &str| {
            config
                .readers(file)
                .unwrap()
                .into_keys()
                .collect::<Vec<_>>()
        };
        assert_eq!(names("data/web1.cvl"), ["lucas", "web1"]);
        assert_eq!(names("data/web1/tls.key.age"), ["lucas", "web1"]);
        assert_eq!(names("data/smtp.cvl"), ["db1", "lucas", "web1"]);
        assert!(config.readers("data/web2.cvl").is_err());
        assert!(config.readers("roles/web.cvl").is_err());
        assert!(config.readers("data/web1/../db1.cvl").is_err());
    }

    #[test]
    fn a_pattern_stands_for_several_hosts() {
        let readers = |entry: &str| {
            let config: Config = toml::from_str(&format!(
                r#"
                admins = {{ lucas = "k1" }}
                hosts = {{ web1 = "k2", web2 = "k3", db1 = "k4", "a.web" = "k5" }}
                shared = {{ "data/x.cvl" = ["{entry}"] }}
                "#
            ))
            .unwrap();
            let readers = config.readers("data/x.cvl");
            readers.map(|r| r.into_keys().collect::<Vec<_>>().join(" "))
        };
        assert_eq!(readers("web*").unwrap(), "lucas web1 web2");
        assert_eq!(readers("*1").unwrap(), "db1 lucas web1");
        assert_eq!(readers("*").unwrap(), "a.web db1 lucas web1 web2");
        assert_eq!(readers("a.*b").unwrap(), "a.web lucas");
        // A dot is only a dot, and a name with no star is only that name.
        for wrong in ["wbe*", "w.b*", "web", "web?"] {
            assert!(readers(wrong).is_err(), "{wrong}");
        }
        let none: Config = toml::from_str(
            r#"
            admins = { lucas = "k1" }
            shared = { "data/x.cvl" = ["*"] }
            "#,
        )
        .unwrap();
        assert_eq!(none.readers("data/x.cvl").unwrap().len(), 1);
    }
}
