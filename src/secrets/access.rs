//! Who can open a file with secrets, and how that is changed.
//!
//! Each data file has one key, and all its secrets are encrypted for that. The file holds the key itself, encrypted for
//! everybody who may read the file, in a call that Caravel writes at its top:
//!
//! ```lua
//! caravel.unlock{
//!   key  = "...",
//!   hash = "...",
//! }
//! ```
//!
//! `hash` is of the public keys that `key` is encrypted for. If it is not that of the readers that `secrets.toml` says, the
//! file is out of date. An encrypted file, such as `web.key.age`, is encrypted for its readers directly, and has the
//! hash in its header.
//!
//! Whoever can change the repository is trusted: they could run anything as root on the hosts anyway. So nothing here
//! protects `secrets.toml`. What it does is show what a change gives to whom, as people make mistakes.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{Read as _, Write as _};
use std::ops::Range;
use std::path::Path;

use age::secrecy::ExposeSecret as _;
use age::x25519::Identity;
use age::{DecryptError, EncryptError};
use age_core::format::{FileKey as AgeKey, Stanza};
use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest as _, Sha256};

use super::{
    Change, Config, Keys, Kind, Marker, Readers, SECRETS_FILE, is_encrypted_file, markers,
    parse_recipient, rewrite, secret_call, secret_files,
};
use crate::luau::{Token, line, literal, tokens};
use crate::project::secrets_config;

/// The lines in an age header that Caravel adds. Other programs that know the format ignore them.
const KEY_TAG: &str = "caravel-key";
const READERS_TAG: &str = "caravel-readers";

/// Enough of a hash to tell keys apart.
fn key_id(public: &str) -> String {
    hex::encode(&Sha256::digest(public.as_bytes())[..8])
}

/// The same for all of them, whatever their names and their order.
pub fn hash_of(readers: &Readers) -> String {
    let keys: BTreeSet<&str> = readers.values().map(String::as_str).collect();
    let keys = keys.into_iter().collect::<Vec<_>>().join("\n");
    hex::encode(&Sha256::digest(keys.as_bytes())[..16])
}

struct Note(&'static str, String);

impl age::Recipient for Note {
    fn wrap_file_key(&self, _: &AgeKey) -> Result<(Vec<Stanza>, HashSet<String>), EncryptError> {
        let line = Stanza {
            tag: self.0.into(),
            args: vec![self.1.clone()],
            body: vec![],
        };
        Ok((vec![line], HashSet::new()))
    }
}

/// What a [`Note`] in something encrypted says.
fn noted<'a>(ciphertext: &'a [u8], tag: &str) -> Option<&'a str> {
    (ciphertext.split(|b| *b == b'\n'))
        .take_while(|line| !line.starts_with(b"---"))
        .filter_map(|line| std::str::from_utf8(line).ok())
        .find_map(|line| {
            line.strip_prefix("-> ")?
                .strip_prefix(tag)?
                .strip_prefix(' ')
        })
}

fn encrypt(plain: &[u8], readers: &Readers, notes: &[Note]) -> Result<Vec<u8>> {
    let keys = readers
        .iter()
        .map(|(name, public)| parse_recipient(name, public))
        .collect::<Result<Vec<_>>>()?;
    let keys = keys.iter().map(|key| key as &dyn age::Recipient);
    let notes = notes.iter().map(|note| note as &dyn age::Recipient);
    let encryptor = age::Encryptor::with_recipients(keys.chain(notes))?;
    let mut out = vec![];
    let mut writer = encryptor.wrap_output(&mut out)?;
    writer.write_all(plain)?;
    writer.finish()?;
    Ok(out)
}

/// None of the keys opens it.
#[derive(Debug)]
struct NoKey;

impl std::fmt::Display for NoKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("it is not encrypted for this key")
    }
}

impl std::error::Error for NoKey {}

fn decrypt(ciphertext: &[u8], keys: &[Identity]) -> Result<Vec<u8>> {
    let decryptor = age::Decryptor::new_buffered(ciphertext).context("not something encrypted")?;
    let mut reader = decryptor
        .decrypt(keys.iter().map(|key| key as &dyn age::Identity))
        .map_err(|e| match e {
            DecryptError::NoMatchingKeys => anyhow::Error::new(NoKey),
            e => anyhow!("damaged: {e}"),
        })?;
    let mut plain = vec![];
    reader.read_to_end(&mut plain).context("damaged")?;
    Ok(plain)
}

// --- the key of a data file ------------------------------------------------------

pub struct FileKey {
    identity: Identity,
    public: String,
}

impl From<Identity> for FileKey {
    fn from(identity: Identity) -> Self {
        let public = identity.to_public().to_string();
        Self { identity, public }
    }
}

impl FileKey {
    pub fn generate() -> Self {
        Identity::generate().into()
    }

    /// The `key` in the `caravel.unlock` of a file. `base` is only for the message if it cannot be opened.
    pub fn open(base: &Path, file: &str, key: &str, keys: &Keys) -> Result<Self> {
        let sealed = STANDARD.decode(key).with_context(|| damaged(file))?;
        let secret = open(base, file, &sealed, keys)?;
        let secret = std::str::from_utf8(&secret).with_context(|| damaged(file))?;
        let identity: Identity = secret.parse().map_err(|_| anyhow!(damaged(file)))?;
        Ok(identity.into())
    }

    /// The call for the top of the file, for these readers.
    pub fn unlock_for(&self, readers: &Readers) -> Result<String> {
        let hash = hash_of(readers);
        let notes = [
            Note(KEY_TAG, key_id(&self.public)),
            Note(READERS_TAG, hash.clone()),
        ];
        let secret = self.identity.to_string();
        let key = encrypt(secret.expose_secret().as_bytes(), readers, &notes)?;
        Ok(format!(
            "caravel.unlock{{\n  key  = \"{}\",\n  hash = \"{hash}\",\n}}",
            STANDARD.encode(key)
        ))
    }

    /// An inline value, ready to put inside `caravel.secret("...")`.
    pub fn encrypt(&self, plain: &str) -> Result<String> {
        let mine = Readers::from([("the file".to_string(), self.public.clone())]);
        let note = [Note(KEY_TAG, key_id(&self.public))];
        Ok(STANDARD.encode(encrypt(plain.as_bytes(), &mine, &note)?))
    }

    pub fn decrypt(&self, file: &str, value: &str) -> Result<String> {
        let sealed = (STANDARD.decode(value))
            .with_context(|| format!("{file} holds something that is not an encrypted value"))?;
        if noted(&sealed, KEY_TAG).is_some_and(|id| id != key_id(&self.public)) {
            bail!(other_key(file));
        }
        let plain = decrypt(&sealed, std::slice::from_ref(&self.identity))
            .with_context(|| format!("{file} holds a secret that cannot be opened"))?;
        String::from_utf8(plain).context("the value is not text")
    }
}

fn damaged(file: &str) -> String {
    format!("the key in caravel.unlock in {file} is damaged")
}

fn other_key(file: &str) -> String {
    format!(
        "{file} holds a secret that was encrypted for the key of another file, or for one that this file had before. After a merge, take the \
         caravel.unlock of the other side. Otherwise, enter the secret again here"
    )
}

/// The call `caravel.unlock{ key = "...", hash = "..." }` in a data file.
#[derive(Debug)]
pub struct Unlock {
    pub span: Range<usize>,
    pub key: String,
    hash: String,
}

impl Unlock {
    /// The one in this code, if there is one.
    pub fn find(code: &str) -> Result<Option<Self>> {
        let tokens = tokens(code)?;
        let word = |i: usize| match tokens.get(i) {
            Some((Token::Word, span)) => &code[span.clone()],
            _ => "",
        };
        let is =
            |i: usize, byte| matches!(tokens.get(i), Some((Token::Symbol(b), _)) if *b == byte);
        let text = |i: usize| match tokens.get(i) {
            Some((Token::Text, span)) => literal(&code[span.clone()]).ok(),
            _ => None,
        };
        let mut found = None;
        for i in 0..tokens.len() {
            if word(i) != "caravel" || !is(i + 1, b'.') || word(i + 2) != "unlock" {
                continue;
            }
            let start = tokens[i].1.start;
            let wrong = || {
                format!(
                    "line {}: caravel.unlock is not as Caravel wrote it. Get it back from git, as the secrets cannot be opened without it",
                    line(code, start)
                )
            };
            // caravel . unlock { key = "..." , hash = "..." , }
            let fits = is(i + 3, b'{')
                && word(i + 4) == "key"
                && is(i + 5, b'=')
                && is(i + 7, b',')
                && word(i + 8) == "hash"
                && is(i + 9, b'=');
            let end = i + 11 + usize::from(is(i + 11, b','));
            let (key, hash) = (text(i + 6), text(i + 10));
            let (true, true, Some(key), Some(hash)) = (fits, is(end, b'}'), key, hash) else {
                bail!(wrong());
            };
            if found.is_some() {
                bail!(
                    "line {}: there is a second caravel.unlock, as after merging two changes. Keep the one that the secrets were made with",
                    line(code, start)
                );
            }
            found = Some(Self {
                span: start..tokens[end].1.end,
                key,
                hash,
            });
        }
        Ok(found)
    }

    /// The key of the file.
    pub fn open(&self, base: &Path, file: &str, keys: &Keys) -> Result<FileKey> {
        FileKey::open(base, file, &self.key, keys)
    }

    /// The hash, unless a merge put it beside another key.
    fn hash(&self) -> Option<String> {
        let sealed = STANDARD.decode(&self.key).ok()?;
        (noted(&sealed, READERS_TAG) == Some(&self.hash)).then(|| self.hash.clone())
    }

    /// Whether these are the readers that the key is encrypted for.
    pub fn is_for(&self, readers: &Readers) -> bool {
        self.hash() == Some(hash_of(readers))
    }

    /// Whether the secrets in the code are for this key, as far as that can be seen without opening it.
    pub fn fits(&self, file: &str, secrets: &[Marker]) -> Result<()> {
        let sealed = STANDARD.decode(&self.key).with_context(|| damaged(file))?;
        let id = noted(&sealed, KEY_TAG);
        for marker in secrets.iter().filter(|m| m.kind == Kind::Secret) {
            // What is not base64 is reported when it is opened.
            let value = STANDARD.decode(&marker.value).unwrap_or_default();
            if noted(&value, KEY_TAG).is_some_and(|other| Some(other) != id) {
                bail!(other_key(file));
            }
        }
        Ok(())
    }
}

/// Code with this call at its top, in place of the one that it has, or without any.
pub fn with_unlock(code: &str, call: Option<&str>) -> Result<String> {
    let mut code = code.to_string();
    if let Some(old) = Unlock::find(&code)? {
        let rest = code[old.span.end..].trim_start_matches([' ', '\t', '\r', '\n', ';']);
        // Not the indentation of the line that follows.
        let end = code.len() - rest.len();
        let end = code[old.span.end..end]
            .rfind('\n')
            .map_or(end, |at| old.span.end + at + 1);
        code.replace_range(old.span.start..end, "");
    }
    let Some(call) = call else { return Ok(code) };
    // Directives such as `--!strict` only count in the first lines.
    let directives: usize = (code.split_inclusive('\n'))
        .take_while(|line| line.starts_with("--!"))
        .map(str::len)
        .sum();
    let (first, rest) = code.split_at(directives);
    let gap = if first.is_empty() || first.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    Ok(format!(
        "{first}{gap}{call}\n\n{}",
        rest.trim_start_matches('\n')
    ))
}

// --- encrypted files --------------------------------------------------------------

/// A whole file, such as a private key, for its readers.
pub fn encrypt_file(plain: &[u8], readers: &Readers) -> Result<Vec<u8>> {
    encrypt(plain, readers, &[Note(READERS_TAG, hash_of(readers))])
}

/// Open something that is encrypted for the readers of `file`.
pub fn open(base: &Path, file: &str, sealed: &[u8], keys: &Keys) -> Result<Vec<u8>> {
    decrypt(sealed, keys.get()?).map_err(|e| match e.is::<NoKey>() {
        true => anyhow!(cannot_open(base, file, keys)),
        false => e.context(format!("{file} holds something that cannot be opened")),
    })
}

fn cannot_open(base: &Path, file: &str, keys: &Keys) -> String {
    let readers = secrets_config(base).and_then(|config| Ok((config.readers(file)?, config)));
    let Ok((readers, config)) = readers else {
        return format!("your key cannot open {file}");
    };
    let mine = keys.public().unwrap_or_default();
    match readers.values().any(|key| mine.contains(key)) {
        true => format!(
            "your key cannot open {file} yet: {SECRETS_FILE} lets it, but that was not applied. Somebody who can open the \
             file has to run `caravel secrets rekey`"
        ),
        false => format!(
            "your key cannot open {file}, which is for: {}",
            config.hosts_in(&readers)
        ),
    }
}

// --- changing who can read ----------------------------------------------------------

/// A file that is not encrypted for those who should read it.
pub struct Step {
    pub file: String,
    /// Who should.
    pub readers: Readers,
    /// What changes, if it is known who could read it before. A hash only says that something did.
    pub known: Option<(Readers, Readers)>,
}

impl Step {
    /// Who can read it after this and could not before.
    pub fn gained(&self) -> impl Iterator<Item = &String> {
        self.known.iter().flat_map(|(gained, _)| gained.keys())
    }

    pub fn lost(&self) -> impl Iterator<Item = &String> {
        self.known.iter().flat_map(|(_, lost)| lost.keys())
    }

    /// Whether somebody may keep a key that should not open it any more.
    fn needs_new_key(&self) -> bool {
        self.known.as_ref().is_none_or(|(_, lost)| !lost.is_empty())
    }
}

/// How one file with secrets is, as far as that can be seen without any key. `lint`, `status` and every change go by this.
pub struct State {
    /// It has a value that is not encrypted yet.
    pub is_waiting: bool,
    /// What has to be done if it is for others than it should be, or what is wrong with it.
    pub step: Result<Option<Step>>,
}

impl State {
    /// `old` is what `secrets.toml` said before.
    pub fn of(base: &Path, file: &str, config: &Config, old: &Config) -> Self {
        let mut is_waiting = false;
        let step = || {
            let hash = hash_in(base, file, &mut is_waiting)?;
            let readers = config.readers(file).with_context(|| file.to_string())?;
            Ok(hash.and_then(|hash| step(file, hash.as_deref(), readers, old)))
        };
        Self {
            step: { step }(),
            is_waiting,
        }
    }
}

/// The hash in a file, and nothing if nothing in it is encrypted.
fn hash_in(base: &Path, file: &str, is_waiting: &mut bool) -> Result<Option<Option<String>>> {
    let path = base.join(file);
    let contents = fs::read(&path).with_context(|| format!("reading {file}"))?;
    if is_encrypted_file(&path) {
        return Ok(Some(noted(&contents, READERS_TAG).map(String::from)));
    }
    let code = std::str::from_utf8(&contents).with_context(|| format!("{file} is not text"))?;
    let found = markers(code).with_context(|| file.to_string())?;
    *is_waiting = found.iter().any(|m| m.kind == Kind::Encrypt);
    match Unlock::find(code).with_context(|| file.to_string())? {
        Some(unlock) => {
            unlock.fits(file, &found)?;
            Ok(Some(unlock.hash()))
        }
        None if found.iter().any(|m| m.kind == Kind::Secret) => bail!(no_unlock(file)),
        None => Ok(None),
    }
}

/// What to do with a file that has this hash, if that is not of its `readers`.
fn step(file: &str, hash: Option<&str>, readers: Readers, old: &Config) -> Option<Step> {
    if hash == Some(&hash_of(&readers)) {
        return None;
    }
    let before = old.readers(file).ok();
    let before = before.filter(|before| hash == Some(&hash_of(before)));
    let without = |a: &Readers, b: &Readers| -> Readers {
        let others = a.iter().filter(|(name, key)| b.get(*name) != Some(key));
        others.map(|(n, k)| (n.clone(), k.clone())).collect()
    };
    Some(Step {
        known: before.map(|before| (without(&readers, &before), without(&before, &readers))),
        file: file.to_string(),
        readers,
    })
}

/// Every file whose readers are others than those in `config`. What is wrong with any file is an error, as nothing is changed then.
pub fn steps(base: &Path, config: &Config, old: &Config) -> Result<Vec<Step>> {
    let files = secret_files(base)?.into_iter();
    let steps = files.map(|file| State::of(base, &file, config, old).step);
    steps.filter_map(Result::transpose).collect()
}

/// Encrypt a file for its readers. Takes a key that can open it now.
pub fn carry_out(base: &Path, step: &Step, keys: &Keys) -> Result<Change> {
    let (file, readers) = (step.file.as_str(), &step.readers);
    let path = base.join(file);
    let before = fs::read(&path).with_context(|| format!("reading {file}"))?;
    if is_encrypted_file(&path) {
        let plain = open(base, file, &before, keys)?;
        let after = encrypt_file(&plain, readers)?;
        return Ok(Change {
            path,
            before: Some(before),
            after,
        });
    }
    let code = std::str::from_utf8(&before).with_context(|| format!("{file} is not text"))?;
    let unlock = Unlock::find(code)?.with_context(|| no_unlock(file))?;
    let old = unlock.open(base, file, keys)?;
    unlock.fits(file, &markers(code)?)?;
    let (key, code) = match step.needs_new_key() {
        false => (old, code.to_string()),
        true => {
            let new = FileKey::generate();
            let code = rewrite(code, |marker| {
                Ok(match marker.kind {
                    Kind::Encrypt => code[marker.span.clone()].to_string(),
                    Kind::Secret => secret_call(&new.encrypt(&old.decrypt(file, &marker.value)?)?),
                })
            })?;
            (new, code)
        }
    };
    let span = Unlock::find(&code)?.with_context(|| no_unlock(file))?.span;
    let mut after = code;
    after.replace_range(span, &key.unlock_for(readers)?);
    Ok(Change {
        path,
        before: Some(before),
        after: after.into_bytes(),
    })
}

pub fn no_unlock(file: &str) -> String {
    format!(
        "{file} holds encrypted secrets, but no caravel.unlock with the key to open them. Get it back from git"
    )
}
