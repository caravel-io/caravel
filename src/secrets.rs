//! Encrypted values and files.
//!
//! Each secret file has its own `age` keypair. Its values are encrypted to the file's
//! public key, and the file's private key is encrypted to the people and hosts allowed
//! to read it, in `secrets.lock`. Adding a reader therefore only rewrites the lock;
//! removing one makes a new file key and re-encrypts that file.
//!
//! Keys are classic X25519, which `age` marks as deprecated in favour of post-quantum
//! ones. Those make each public key about 2,000 characters and each value about 2,400,
//! too long to keep in `Caravel.toml` and data files by hand. Revisit this: secrets kept
//! in git could be recorded now and broken by a future quantum computer.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use age::secrecy::ExposeSecret;
use age::x25519::{Identity, Recipient};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const LOCK_FILE: &str = "secrets.lock";
/// Where a host keeps its private key.
pub const HOST_KEY_FILE: &str = "/etc/caravel/secret-key.txt";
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
    /// Other secret files, each with the hosts that can read it.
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
            bail!("no [secrets.admins] in Caravel.toml; run `caravel secret init`");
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
            add(host)?;
        }
        Ok(readers)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Who the private key below is encrypted to.
    pub readers: Readers,
    /// The file's public key; its values are encrypted to this.
    pub public: String,
    /// The file's private key, encrypted to the readers.
    pub private: String,
}

pub type Lock = BTreeMap<String, Entry>;

pub fn read_lock(base: &Path) -> Result<Lock> {
    let path = base.join(LOCK_FILE);
    match fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).with_context(|| {
            format!(
                "reading {}; after a merge conflict, keep one side and run `caravel secret sync`",
                path.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Lock::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn lock_text(lock: &Lock) -> Result<String> {
    Ok(format!(
        "# Written by caravel; do not edit. See `caravel secret sync`.\n\n{}",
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
    std::env::home_dir().map(|home| home.join(".config/caravel/secret-key.txt"))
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
            "no private key: make one with `caravel secret keygen`, or give --key-file \
             (looked in ~/.config/caravel/secret-key.txt and {HOST_KEY_FILE})"
        );
    }
    Ok(found)
}

// --- encryption --------------------------------------------------------------

fn encrypt_to(recipients: &[Recipient], plaintext: &[u8]) -> Result<Vec<u8>> {
    let encryptor =
        age::Encryptor::with_recipients(recipients.iter().map(|r| r as &dyn age::Recipient))?;
    let mut out = vec![];
    let mut writer = encryptor.wrap_output(&mut out)?;
    writer.write_all(plaintext)?;
    writer.finish()?;
    Ok(out)
}

fn decrypt_with(identities: &[Identity], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let decryptor = age::Decryptor::new_buffered(age::armor::ArmoredReader::new(ciphertext))?;
    let mut reader = decryptor.decrypt(identities.iter().map(|i| i as &dyn age::Identity))?;
    let mut out = vec![];
    reader.read_to_end(&mut out)?;
    Ok(out)
}

/// An inline value, ready to put inside `caravel.secret("...")`.
pub fn encrypt_value(public: &str, plaintext: &str) -> Result<String> {
    let recipient = parse_recipient("file key", public)?;
    Ok(STANDARD.encode(encrypt_to(&[recipient], plaintext.as_bytes())?))
}

pub fn decrypt_value(key: &Identity, value: &str) -> Result<String> {
    let bytes = STANDARD
        .decode(value)
        .context("this is not an encrypted value")?;
    let plain = decrypt_with(std::slice::from_ref(key), &bytes).context(
        "this value was not encrypted for this file; make it with `secret encrypt --for`",
    )?;
    String::from_utf8(plain).context("the value is not text")
}

pub fn encrypt_bytes(public: &str, plaintext: &[u8]) -> Result<Vec<u8>> {
    encrypt_to(&[parse_recipient("file key", public)?], plaintext)
}

pub fn decrypt_bytes(key: &Identity, ciphertext: &[u8]) -> Result<Vec<u8>> {
    decrypt_with(std::slice::from_ref(key), ciphertext)
}

/// A file's private key, if one of `identities` is allowed to have it.
pub fn unlock(file: &str, entry: &Entry, identities: &[Identity]) -> Result<Identity> {
    let plain = decrypt_with(identities, entry.private.as_bytes()).map_err(|_| {
        let readers: Vec<&str> = entry.readers.keys().map(String::as_str).collect();
        anyhow!(
            "your key cannot open {file}; it is encrypted for {}",
            readers.join(", ")
        )
    })?;
    String::from_utf8(plain)?
        .parse()
        .map_err(|e| anyhow!("{file}: damaged file key in {LOCK_FILE}: {e}"))
}

/// A new file key, locked to `readers`.
fn new_entry(readers: &Readers) -> Result<(Entry, Identity)> {
    let key = Identity::generate();
    let entry = Entry {
        readers: readers.clone(),
        public: key.to_public().to_string(),
        private: wrap(&key, readers)?,
    };
    Ok((entry, key))
}

fn wrap(key: &Identity, readers: &Readers) -> Result<String> {
    let recipients = readers
        .iter()
        .map(|(name, public)| parse_recipient(name, public))
        .collect::<Result<Vec<_>>>()?;
    let encryptor =
        age::Encryptor::with_recipients(recipients.iter().map(|r| r as &dyn age::Recipient))?;
    let mut out = vec![];
    let armor = age::armor::ArmoredWriter::wrap_output(&mut out, age::armor::Format::AsciiArmor)?;
    let mut writer = encryptor.wrap_output(armor)?;
    writer.write_all(key.to_string().expose_secret().as_bytes())?;
    writer.finish()?.finish()?;
    Ok(String::from_utf8(out)?)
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

/// Find the `caravel.secret` and `caravel.encrypt` calls with a literal argument,
/// outside comment lines.
pub fn markers(code: &str) -> Result<Vec<Marker>> {
    let mut found = vec![];
    for (name, kind) in [
        ("caravel.secret(", Kind::Secret),
        ("caravel.encrypt(", Kind::Encrypt),
    ] {
        for (start, _) in code.match_indices(name) {
            let line_start = code[..start].rfind('\n').map_or(0, |i| i + 1);
            if code[line_start..start].contains("--") {
                continue;
            }
            let rest = &code[start + name.len()..];
            let trimmed = rest.trim_start();
            let offset = start + name.len() + (rest.len() - trimmed.len());
            let Some((value, length)) = literal(trimmed)? else {
                continue;
            };
            let after = &code[offset + length..];
            let close = after.trim_start();
            if !close.starts_with(')') {
                continue;
            }
            let end = offset + length + (after.len() - close.len()) + 1;
            found.push(Marker {
                kind,
                span: start..end,
                value,
            });
        }
    }
    found.sort_by_key(|m| m.span.start);
    Ok(found)
}

/// Read a Lua string literal at the start of `s`: its value and length in bytes.
fn literal(s: &str) -> Result<Option<(String, usize)>> {
    if let Some(quote) = s.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let mut value = String::new();
        let mut chars = s.char_indices().skip(1);
        while let Some((i, c)) = chars.next() {
            match c {
                c if c == quote => return Ok(Some((value, i + 1))),
                '\n' => break,
                '\\' => value.push(match chars.next().map(|(_, c)| c) {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some(c @ ('\\' | '"' | '\'')) => c,
                    _ => bail!("unsupported escape in a secret; use [[ ]] instead"),
                }),
                c => value.push(c),
            }
        }
        bail!("unfinished string in a secret");
    }
    let Some(rest) = s.strip_prefix('[') else {
        return Ok(None);
    };
    let level = rest.len() - rest.trim_start_matches('=').len();
    let Some(body) = rest[level..].strip_prefix('[') else {
        return Ok(None);
    };
    let close = format!("]{}]", "=".repeat(level));
    let end = body.find(&close).context("unfinished [[ ]] in a secret")?;
    // As in Lua, a newline straight after the opening bracket is not part of the string.
    let value = body[..end].strip_prefix('\n').unwrap_or(&body[..end]);
    Ok(Some((
        value.to_string(),
        s.len() - body.len() + end + close.len(),
    )))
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
                        && !markers(&fs::read_to_string(&path)?)
                            .with_context(|| path.display().to_string())?
                            .is_empty()));
            if secret {
                found.push(name_of(base, &path)?);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// What `sync` will do to one file.
#[derive(Debug)]
pub struct Step {
    pub file: String,
    /// Readers gaining access, with their keys.
    pub added: Readers,
    /// Names losing access.
    pub removed: Vec<String>,
    /// The file no longer exists, so its key is dropped.
    pub gone: bool,
}

/// What it would take for the lock to give `file` the readers it should have, if
/// anything.
pub fn step_for(lock: &Lock, config: &Config, file: &str) -> Result<Option<Step>> {
    let wanted = config.readers(file)?;
    let have = lock
        .get(file)
        .map(|e| e.readers.clone())
        .unwrap_or_default();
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
    let changed = !added.is_empty() || !removed.is_empty();
    Ok(changed.then(|| Step {
        file: file.to_string(),
        added,
        removed,
        gone: false,
    }))
}

/// Compare `secrets.lock` with what `Caravel.toml` asks for. Needs no key.
pub fn plan(base: &Path, config: &Config) -> Result<Vec<Step>> {
    let lock = read_lock(base)?;
    let mut files = secret_files(base)?;
    // A file may have a key before it has any value pasted into it.
    files.extend(lock.keys().filter(|f| base.join(f).exists()).cloned());
    files.sort();
    files.dedup();
    let mut steps = vec![];
    for file in &files {
        steps.extend(step_for(&lock, config, file)?);
    }
    for (file, entry) in &lock {
        if !files.contains(file) {
            steps.push(Step {
                file: file.clone(),
                added: Readers::new(),
                removed: entry.readers.keys().cloned().collect(),
                gone: true,
            });
        }
    }
    Ok(steps)
}

/// Carry out a plan. Everything is worked out before anything is written.
pub fn sync(base: &Path, config: &Config, steps: &[Step], keys: &[Identity]) -> Result<()> {
    let mut lock = read_lock(base)?;
    let mut writes: Vec<(PathBuf, Vec<u8>)> = vec![];
    for step in steps {
        if step.gone {
            lock.remove(&step.file);
            continue;
        }
        let path = base.join(&step.file);
        let wanted = config.readers(&step.file)?;
        match lock.get(&step.file) {
            None => {
                if path.exists()
                    && !is_encrypted_file(&path)
                    && markers(&fs::read_to_string(&path)?)?
                        .iter()
                        .any(|m| m.kind == Kind::Secret)
                {
                    bail!(
                        "{} has encrypted values but no key in {LOCK_FILE}; restore the lock \
                         from git",
                        step.file
                    );
                }
                let (entry, _) = new_entry(&wanted)?;
                lock.insert(step.file.clone(), entry);
            }
            // Only new readers: lock the same file key to them as well.
            Some(entry) if step.removed.is_empty() => {
                let key = unlock(&step.file, entry, keys)?;
                let mut entry = entry.clone();
                entry.private = wrap(&key, &wanted)?;
                entry.readers = wanted;
                lock.insert(step.file.clone(), entry);
            }
            // Someone loses access, so they must not hold the key for what comes next.
            Some(entry) => {
                let old = unlock(&step.file, entry, keys)?;
                let (entry, _) = new_entry(&wanted)?;
                if path.exists() {
                    writes.push((path.clone(), reencrypt(&path, &old, &entry.public)?));
                }
                lock.insert(step.file.clone(), entry);
            }
        }
    }
    writes.push((base.join(LOCK_FILE), lock_text(&lock)?.into_bytes()));
    for (path, contents) in writes {
        write_atomically(&path, &contents)?;
    }
    Ok(())
}

fn reencrypt(path: &Path, old: &Identity, public: &str) -> Result<Vec<u8>> {
    let context = || path.display().to_string();
    if is_encrypted_file(path) {
        let plain = decrypt_bytes(old, &fs::read(path)?).with_context(context)?;
        return encrypt_bytes(public, &plain);
    }
    let code = fs::read_to_string(path)?;
    let code = rewrite(&code, |marker| {
        Ok(match marker.kind {
            Kind::Encrypt => code[marker.span.clone()].to_string(),
            Kind::Secret => {
                let plain = decrypt_value(old, &marker.value).with_context(context)?;
                format!("caravel.secret(\"{}\")", encrypt_value(public, &plain)?)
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
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    let permissions = fs::metadata(path)
        .map(|m| m.permissions())
        .unwrap_or_else(|_| std::os::unix::fs::PermissionsExt::from_mode(0o644));
    file.as_file().set_permissions(permissions)?;
    file.write_all(contents)?;
    file.persist(path)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// What is wrong with a project's secrets, found without any key. Empty if nothing.
pub fn problems(base: &Path, config: &Config) -> Result<Vec<String>> {
    let mut problems = vec![];
    for file in secret_files(base)? {
        let path = base.join(&file);
        if !is_encrypted_file(&path)
            && markers(&fs::read_to_string(&path)?)?
                .iter()
                .any(|m| m.kind == Kind::Encrypt)
        {
            problems.push(format!(
                "{file} has a value that is not encrypted yet: run `caravel secret edit {file}`"
            ));
        }
    }
    for step in plan(base, config)? {
        problems.push(format!(
            "{LOCK_FILE} is out of date for {}: run `caravel secret sync`",
            step.file
        ));
    }
    Ok(problems)
}

// --- during a run ------------------------------------------------------------

/// Decrypts for one run and remembers what it revealed, so output can be masked.
pub struct Session {
    base: PathBuf,
    config: Config,
    key_file: Option<PathBuf>,
    /// File keys already unlocked.
    unlocked: RefCell<BTreeMap<String, Identity>>,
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
            config: config.clone(),
            key_file,
            unlocked: RefCell::default(),
            revealed: RefCell::default(),
            short: RefCell::default(),
        })
    }

    pub fn file_key(&self, file: &str) -> Result<Identity> {
        if let Some(key) = self.unlocked.borrow().get(file) {
            return Ok(key.clone());
        }
        let lock = read_lock(&self.base)?;
        let entry = lock.get(file).with_context(|| {
            // Explain a missing rule before a missing key.
            match self.config.readers(file) {
                Ok(_) => format!("{file} is not in {LOCK_FILE}; run `caravel secret sync`"),
                Err(e) => e.to_string(),
            }
        })?;
        let key = unlock(file, entry, &identities(self.key_file.as_deref())?)?;
        self.unlocked
            .borrow_mut()
            .insert(file.to_string(), key.clone());
        Ok(key)
    }

    /// An inline value from `file`.
    pub fn value(&self, file: &str, value: &str) -> Result<String> {
        let plain =
            decrypt_value(&self.file_key(file)?, value).with_context(|| file.to_string())?;
        self.reveal(&plain);
        Ok(plain)
    }

    /// The contents of an encrypted file.
    pub fn file(&self, path: &Path) -> Result<Vec<u8>> {
        let resolved = path
            .canonicalize()
            .with_context(|| format!("finding {}", path.display()))?;
        let name = name_of(&self.base, &resolved)?;
        let plain = decrypt_bytes(&self.file_key(&name)?, &fs::read(&resolved)?)
            .with_context(|| format!("decrypting {name}"))?;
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
  d = caravel.encrypt(variable),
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
    }
}
