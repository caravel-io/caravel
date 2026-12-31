//! Encrypted values and files.
//!
//! Each file with secrets has a key pair of its own, and its values are encrypted with `age` for that. The public key is in
//! `Caravel.toml`, so anybody can encrypt. The private one is in `secrets.lock`, once for each person and host that may
//! read the file: see [`lock`]. So a value is short however many can read it, and a new reader changes no value.
//!
//! The name of the file a value belongs to is encrypted with it: someone who can change the
//! repository cannot move one host's secret into another's file and have it encrypted again for the wrong host.
//!
//! Keys are classic X25519, which `age` marks as deprecated in favor of post-quantum
//! ones. Those make each public key about 2,000 characters and each value about 2,400,
//! too long to keep in `Caravel.toml` and data files by hand. Revisit this: secrets kept
//! in git could be recorded now and broken by a future quantum computer.
#![allow(deprecated)]

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::ops::Range;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use age::secrecy::ExposeSecret;
use age::x25519::{Identity, Recipient};
use age::{DecryptError, EncryptError};
use age_core::format::{FileKey as AgeKey, Stanza};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use schemars::JsonSchema;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::config;
use crate::luau::{Token, line, literal, tokens};
use crate::output;
use crate::project::{EXTENSION, files_below, secrets_config};

pub mod lock;

use lock::{FileKey, Lock, Plan};

pub const LOCK_FILE: &str = "secrets.lock";
/// Encrypted files end in this.
pub const ENCRYPTED_EXTENSION: &str = "age";

/// Who can read the encrypted values and files of the project. You write `files`, and the commands of [`caravel secrets`](../guide/secrets.md) write
/// the rest. A change only counts after `caravel secrets rekey`.
///
/// ```toml
/// [tags]
/// db = ["db*"]
///
/// [secrets.files]
/// "data/smtp.cvl" = ["mail1", "@db"]
///
/// [secrets.global]
/// anne = "age1..."
///
/// [secrets.hosts]
/// db1 = "age1..."
/// mail1 = "age1..."
///
/// [secrets.keys]
/// "data/smtp.cvl" = "age1..."
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Who can read a file: names of hosts, patterns such as `"web*"`, and tags such as `"@db"`. `*` stands for any text.
    /// Not needed for `data/<hostname>.cvl` and `data/<hostname>/`, which that host can read, nor for `data/common.cvl` and
    /// `data/common/`, which all hosts can read. Any other file can only be read with a global key.
    #[serde(default)]
    pub files: BTreeMap<String, Vec<String>>,
    /// Names and public keys that can read every secret of the project.
    #[serde(default)]
    pub global: BTreeMap<String, String>,
    /// Short hostnames and public keys.
    #[serde(default)]
    pub hosts: BTreeMap<String, String>,
    /// The public key of each file with secrets.
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// `[tags]`, which is beside `[secrets]`.
    #[serde(skip)]
    pub tags: BTreeMap<String, Vec<String>>,
}

/// The name whose data all hosts can read, so no host can have it.
pub const COMMON: &str = "common";

/// Names and public keys.
pub type Readers = BTreeMap<String, String>;

impl Config {
    /// Who may read the secret file at `file` (relative to the base).
    pub fn readers(&self, file: &str) -> Result<Readers> {
        if self.global.is_empty() {
            bail!("no global key in Caravel.toml yet. {FIRST_KEY}");
        }
        // Names also come from the lock, and `rekey` rewrites the files they lead to.
        if !Path::new(file)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            bail!("{file:?} is not a path below the project");
        }
        let mut readers = self.global.clone();
        let mut add = |host: &str| -> Result<()> {
            let key = self
                .hosts
                .get(host)
                .with_context(|| format!("{host:?} is not in [secrets.hosts]"))?;
            if readers
                .insert(host.to_string(), key.clone())
                .is_some_and(|old| &old != key)
            {
                bail!(
                    "{host:?} is both in [secrets.global] and in [secrets.hosts], with different keys"
                );
            }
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

    /// The hosts that an entry of `[secrets.files]` means.
    pub fn meant<'a>(&'a self, entry: &'a str) -> Result<Vec<&'a str>> {
        let Some(tag) = entry.strip_prefix('@') else {
            if !entry.contains('*') {
                if !self.hosts.contains_key(entry) {
                    bail!("{entry:?} is not in [secrets.hosts]; a tag begins with @");
                }
                return Ok(vec![entry]);
            }
            let found = self.matching(entry)?;
            // A new project may have no hosts yet, but "wbe*" is a mistake.
            if found.is_empty() && entry != "*" {
                bail!("no host in [secrets.hosts] matches {entry:?}");
            }
            return Ok(found);
        };
        let Some(hosts) = self.tags.get(tag) else {
            bail!("there is no tag {tag:?} in [tags]");
        };
        // A tag may be about more hosts than those with a key.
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
pub const FIRST_KEY: &str = "Make one with `caravel secrets key create`, add it with `caravel secrets global add NAME KEY`, \
     and run `caravel secrets rekey`";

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

// --- encryption --------------------------------------------------------------

/// Comes before the file name and the secret inside everything encrypted.
const HEADER: &[u8] = b"caravel-secret-1\0";
/// The line in the header of an encrypted value that says which key it is for. Nothing depends on it but messages, as anybody could change it.
const KEY_TAG: &str = "caravel-key";

/// Enough of a hash to tell keys apart.
fn key_id(public: &str) -> String {
    hex::encode(&Sha256::digest(public.as_bytes())[..8])
}

/// Adds the line with [`KEY_TAG`]. Other programs that know the format ignore it.
struct KeyId(String);

impl age::Recipient for KeyId {
    fn wrap_file_key(&self, _: &AgeKey) -> Result<(Vec<Stanza>, HashSet<String>), EncryptError> {
        let line = Stanza {
            tag: KEY_TAG.into(),
            args: vec![self.0.clone()],
            body: vec![],
        };
        Ok((vec![line], HashSet::new()))
    }
}

/// Which key something was encrypted for, from its unencrypted header.
fn made_for(ciphertext: &[u8]) -> Option<&str> {
    (ciphertext.split(|b| *b == b'\n'))
        .take_while(|line| !line.starts_with(b"---"))
        .filter_map(|line| std::str::from_utf8(line).ok())
        .find_map(|line| {
            line.strip_prefix("-> ")?
                .strip_prefix(KEY_TAG)?
                .strip_prefix(' ')
        })
}

/// Encrypt something that belongs to `file` for one public key.
fn seal(header: &[u8], file: &str, name: &str, public: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let (recipient, id) = (parse_recipient(name, public)?, KeyId(key_id(public)));
    let recipients: [&dyn age::Recipient; 2] = [&recipient, &id];
    let encryptor = age::Encryptor::with_recipients(recipients.into_iter())?;
    let mut out = vec![];
    let mut writer = encryptor.wrap_output(&mut out)?;
    for part in [header, file.as_bytes(), b"\0", plain] {
        writer.write_all(part)?;
    }
    writer.finish()?;
    Ok(out)
}

/// Decrypt what [`seal`] made for the same file.
fn open(header: &[u8], file: &str, keys: &[Identity], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let decryptor = age::Decryptor::new_buffered(ciphertext)
        .with_context(|| format!("{file} holds something that is not an encrypted secret"))?;
    let mut reader = decryptor
        .decrypt(keys.iter().map(|i| i as &dyn age::Identity))
        .map_err(|e| match e {
            DecryptError::NoMatchingKeys => {
                anyhow!("{file} holds a secret that was encrypted for another key")
            }
            e => anyhow!("{file} holds a damaged secret: {e}"),
        })?;
    let mut plain = vec![];
    reader
        .read_to_end(&mut plain)
        .with_context(|| format!("{file} holds a damaged secret"))?;
    let (name, secret) = plain
        .strip_prefix(header)
        .and_then(|rest| {
            let end = rest.iter().position(|b| *b == 0)?;
            Some((&rest[..end], &rest[end + 1..]))
        })
        .with_context(|| format!("{file} holds a secret that Caravel did not make"))?;
    if name != file.as_bytes() {
        bail!(moved(file, &String::from_utf8_lossy(name)));
    }
    Ok(secret.to_vec())
}

fn moved(file: &str, from: &str) -> String {
    format!(
        "{file} holds a secret that was encrypted for {from:?}. If you moved it, enter it \
         again; if you did not, someone may be trying to give it to the wrong host"
    )
}

/// Encrypt `plaintext` for the key of `file`, as a secret that belongs to it.
pub fn encrypt_bytes(file: &str, public: &str, plaintext: &[u8]) -> Result<Vec<u8>> {
    seal(HEADER, file, file, public, plaintext)
}

/// Decrypt a secret found in `file`, refusing one that was encrypted for another file.
pub fn decrypt_bytes(
    config: &Config,
    file: &str,
    key: &FileKey,
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    if let Some(why) = wrong_key(config, file, ciphertext) {
        bail!(why);
    }
    open(
        HEADER,
        file,
        std::slice::from_ref(key.identity()),
        ciphertext,
    )
}

/// Why a secret in `file` is not for the key that the file has, if it is not. Needs no key.
fn wrong_key(config: &Config, file: &str, ciphertext: &[u8]) -> Option<String> {
    let id = made_for(ciphertext)?;
    let is_it = |public: &str| key_id(public) == id;
    if config.keys.get(file).is_some_and(|public| is_it(public)) {
        return None;
    }
    let other = config.keys.iter().find(|(_, public)| is_it(public));
    Some(match other {
        Some((from, _)) => moved(file, from),
        None => format!(
            "{file} holds a secret for a key that the file no longer has, as after merging two changes. Enter it again"
        ),
    })
}

/// An inline value, ready to put inside `caravel.secret("...")`.
pub fn encrypt_value(file: &str, public: &str, plaintext: &str) -> Result<String> {
    Ok(STANDARD.encode(encrypt_bytes(file, public, plaintext.as_bytes())?))
}

pub fn decrypt_value(config: &Config, file: &str, key: &FileKey, value: &str) -> Result<String> {
    let bytes = STANDARD
        .decode(value)
        .with_context(|| format!("{file} holds something that is not an encrypted value"))?;
    String::from_utf8(decrypt_bytes(config, file, key, &bytes)?).context("the value is not text")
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

/// The code for a value that [`encrypt_value`] made.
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
    for path in files_below(base)? {
        let code = path.extension().is_some_and(|e| e == EXTENSION);
        let secret = is_encrypted_file(&path) || code && !file_markers(&path)?.is_empty();
        if secret && !path.is_symlink() {
            found.push(name_of(base, &path)?);
        }
    }
    Ok(found)
}

/// Whether anything in `path` is encrypted already, and not only waiting for it.
pub fn holds_secrets(path: &Path) -> Result<bool> {
    Ok(is_encrypted_file(path) || file_markers(path)?.iter().any(|m| m.kind == Kind::Secret))
}

/// The same for a file that need not exist.
pub fn holds_secrets_if_there(path: &Path) -> Result<bool> {
    // One without a key is new, or is replaced as a whole.
    Ok(path.exists() && !is_encrypted_file(path) && holds_secrets(path)?)
}

/// What is wrong with the secrets in a file, as far as it can be seen without a key.
fn damage(base: &Path, config: &Config, file: &str) -> Result<Option<String>> {
    let path = base.join(file);
    if !holds_secrets(&path)? {
        return Ok(None);
    }
    if !config.keys.contains_key(file) {
        return Ok(Some(format!(
            "{file} holds an encrypted secret, but [secrets.keys] in Caravel.toml has no key for it"
        )));
    }
    if is_encrypted_file(&path) {
        return Ok(wrong_key(config, file, &fs::read(&path)?));
    }
    let values = file_markers(&path)?.into_iter();
    let secrets = values.filter(|m| m.kind == Kind::Secret);
    // Something that is not base64 is reported when it is decrypted.
    let mut bytes = secrets.filter_map(|m| STANDARD.decode(&m.value).ok());
    Ok(bytes.find_map(|bytes| wrong_key(config, file, &bytes)))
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

/// The contents of a file, with its secrets encrypted for a new key.
fn reencrypt(
    config: &Config,
    file: &str,
    contents: &[u8],
    old: &FileKey,
    public: &str,
) -> Result<Vec<u8>> {
    if is_encrypted_file(Path::new(file)) {
        return encrypt_bytes(file, public, &decrypt_bytes(config, file, old, contents)?);
    }
    let code = std::str::from_utf8(contents).with_context(|| format!("{file} is not text"))?;
    let code = rewrite(code, |marker| {
        Ok(match marker.kind {
            Kind::Encrypt => code[marker.span.clone()].to_string(),
            Kind::Secret => {
                let plain = decrypt_value(config, file, old, &marker.value)?;
                secret_call(&encrypt_value(file, public, &plain)?)
            }
        })
    })?;
    Ok(code.into_bytes())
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
        let path = base.join(&file);
        if !is_encrypted_file(&path) && file_markers(&path)?.iter().any(|m| m.kind == Kind::Encrypt)
        {
            problems.push(format!(
                "{file} has a value that is not encrypted yet: run `caravel secrets encrypt`"
            ));
        }
    }
    for file in secret_files(base)? {
        problems.extend(damage(base, config, &file)?);
    }
    let waiting = |what: String| {
        format!(
            "{what}, which is not applied yet: somebody with a global key has to run `caravel secrets rekey`"
        )
    };
    match Plan::new(base, config, &Lock::read(base)?, None) {
        Err(e) => problems.push(format!("{e:#}")),
        Ok(plan) => {
            for (names, list) in [(&plan.global, "global"), (&plan.hosts, "hosts")] {
                problems.extend(
                    (names.keys())
                        .map(|name| waiting(format!("{name} is new in [secrets.{list}]"))),
                );
            }
            // Somebody with a new key is in the list above.
            let gone = (plan.gone.iter())
                .filter(|name| !plan.global.contains_key(*name) && !plan.hosts.contains_key(*name));
            problems
                .extend(gone.map(|name| waiting(format!("{name} was taken out of Caravel.toml"))));
            problems.extend((plan.steps.iter()).filter_map(|step| {
                let new = |name: &&String| {
                    !plan.global.contains_key(*name) && !plan.hosts.contains_key(*name)
                };
                let added = step.added.keys().filter(new).map(|n| format!(" + {n}"));
                let removed = (step.removed.iter())
                    .filter(|name| !plan.gone.contains(name))
                    .map(|n| format!(" - {n}"));
                let changes: String = added.chain(removed).collect();
                match step.gone {
                    true => Some(waiting(format!("{} was deleted", step.file))),
                    false if changes.is_empty() => None,
                    false => Some(waiting(format!(
                        "{} has other readers in Caravel.toml ({})",
                        step.file,
                        changes.trim()
                    ))),
                }
            }));
        }
    }
    Ok(problems)
}

// --- during a run ------------------------------------------------------------

/// Decrypts for one run and remembers what it revealed, so output can be masked.
pub struct Session {
    base: PathBuf,
    keys: Keys,
    /// `Caravel.toml` and the lock, read when first needed.
    project: OnceCell<(Config, Lock)>,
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
            project: OnceCell::new(),
            files: RefCell::default(),
            revealed: RefCell::default(),
            short: RefCell::default(),
        })
    }

    fn project(&self) -> Result<&(Config, Lock)> {
        if self.project.get().is_none() {
            let project = (secrets_config(&self.base)?, Lock::read(&self.base)?);
            let _ = self.project.set(project);
        }
        self.project.get().context("reading the project")
    }

    fn key_of(&self, file: &str) -> Result<Rc<FileKey>> {
        if let Some(key) = self.files.borrow().get(file) {
            return Ok(Rc::clone(key));
        }
        let (config, lock) = self.project()?;
        let key = Rc::new(FileKey::open(config, lock, file, &self.keys)?);
        (self.files.borrow_mut()).insert(file.to_string(), Rc::clone(&key));
        Ok(key)
    }

    /// An inline value from `file`.
    pub fn value(&self, file: &str, value: &str) -> Result<String> {
        let plain = decrypt_value(&self.project()?.0, file, &*self.key_of(file)?, value)?;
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
        let plain = decrypt_bytes(&self.project()?.0, &name, &*self.key_of(&name)?, &sealed)?;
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
    fn a_secret_opens_only_for_its_readers_and_in_its_file() {
        let ((anne, a), (web1, w), (eve, _)) = (person(), person(), person());
        let key = FileKey::generate();
        let config = Config {
            global: [("anne".into(), a.clone())].into(),
            hosts: [("web1".into(), w.clone())].into(),
            keys: [("data/web1.cvl".into(), key.public.clone())].into(),
            ..Config::default()
        };
        let readers: Readers = [("anne".into(), a), ("web1".into(), w)].into();
        let me = lock::Me::find(&config.global, &anne).unwrap().unwrap();
        let mut lock = Lock::default();
        let lines = key.lines("data/web1.cvl", &readers, &me).unwrap();
        lock.files.insert("data/web1.cvl".into(), lines.clone());
        let sealed = encrypt_bytes("data/web1.cvl", &key.public, b"x\0y").unwrap();
        for keys in [&anne, &web1] {
            let key = FileKey::open(&config, &lock, "data/web1.cvl", keys).unwrap();
            let plain = decrypt_bytes(&config, "data/web1.cvl", &key, &sealed).unwrap();
            assert_eq!(plain, b"x\0y");
        }
        let error = |config: &Config, lock: &Lock, file: &str, keys: &Keys| {
            let opened = FileKey::open(config, lock, file, keys);
            format!("{:#}", opened.err().unwrap())
        };
        let no = error(&config, &lock, "data/web1.cvl", &eve);
        assert!(no.contains("is for: anne, web1"), "{no}");
        let moved = decrypt_bytes(&config, "data/db1.cvl", &key, &sealed).unwrap_err();
        assert!(
            moved
                .to_string()
                .contains("encrypted for \"data/web1.cvl\""),
            "{moved}"
        );

        // The key of one file as that of another, also if Caravel.toml says so.
        lock.files.insert("data/db1.cvl".into(), lines);
        let mut other = config.clone();
        other.keys.insert("data/db1.cvl".into(), key.public);
        let no = error(&other, &lock, "data/db1.cvl", &anne);
        assert!(no.contains("encrypted for \"data/web1.cvl\""), "{no}");
        // A key that somebody else made.
        let evil = FileKey::generate().lines("data/web1.cvl", &readers, &me);
        lock.files.insert("data/web1.cvl".into(), evil.unwrap());
        let no = error(&config, &lock, "data/web1.cvl", &anne);
        assert!(
            no.contains("does not belong to the one in Caravel.toml"),
            "{no}"
        );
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
            global = { anne = "k1" }
            hosts = { web1 = "k2", web2 = "k3", db1 = "k4" }
            files = { "data/smtp.cvl" = ["db1", "@web"], "data/web1.cvl" = ["db1"], "data/none.cvl" = ["@later"] }
            tags = { web = ["web*", "web1"], later = ["mail*"] }
            "#,
        );
        for (file, readers) in [
            ("data/web1.cvl", "anne db1 web1"),
            ("data/web1/tls.key.age", "anne web1"),
            ("data/smtp.cvl", "anne db1 web1 web2"),
            ("data/common.cvl", "anne db1 web1 web2"),
            ("data/common/ca.key.age", "anne db1 web1 web2"),
            // Only for global keys.
            ("data/none.cvl", "anne"),
            ("data/other.cvl", "anne"),
            ("data/web9/x.age", "anne"),
            ("files/web1.cvl", "anne"),
            ("data/web1.age", "anne"),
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
                global = {{ anne = "k1" }}
                hosts = {{ web1 = "k2", web2 = "k3", db1 = "k4", "a.web" = "k5" }}
                files = {{ "data/x.cvl" = ["{entry}"] }}
                tags = {{ one = ["*1"], nested = ["@one"], web1 = ["db1"] }}
                "#
            ));
            names(&config, "data/x.cvl")
        };
        assert_eq!(readers("web*").unwrap(), "anne web1 web2");
        assert_eq!(readers("*1").unwrap(), "anne db1 web1");
        assert_eq!(readers("*").unwrap(), "a.web anne db1 web1 web2");
        assert_eq!(readers("a.*b").unwrap(), "a.web anne");
        assert_eq!(readers("@one").unwrap(), "anne db1 web1");
        // A host and a tag can have the same name.
        assert_eq!(readers("web1").unwrap(), "anne web1");
        assert_eq!(readers("@web1").unwrap(), "anne db1");
        // A dot is only a dot, and a name with no star is only that name.
        for wrong in ["wbe*", "w.b*", "web", "web?", "@web", "@o*", "@", "@nested"] {
            assert!(readers(wrong).is_err(), "{wrong}");
        }
        let none = config("global = { anne = \"k1\" }\nfiles = { \"data/x.cvl\" = [\"*\"] }");
        assert_eq!(names(&none, "data/x.cvl").unwrap(), "anne");
    }
}
