//! `secrets.lock`: the private key of each file with secrets, for each of its readers.
//!
//! `Caravel.toml` says who should be able to read a file, and has its public key. A private key is
//! here once for each reader, encrypted with the reader's own key. Only `caravel secrets rekey` gives access
//! to anyone new, as that takes somebody who can open the file.
//!
//! Anybody who can change the repository can change this file, so little in it is believed:
//!
//! - The private key of a file has to fit its public key in `Caravel.toml`, which people review, and the name of the file is encrypted with it.
//! - A line has a seal that only somebody who can open the file could make. So nobody can write a line that makes a new
//!   reader look like one that was confirmed.
//!
//! What a forged lock can do is hide that somebody still has access. And encrypting needs no private key, so it cannot check
//! who was confirmed: whoever is in `Caravel.toml` and in a forged lock can read files that are made afterward. The review of
//! `Caravel.toml` is there for that, every command that encrypts prints who can read the file, and the next `rekey` shows them as new.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use age::secrecy::ExposeSecret as _;
use age::x25519::Identity;
use anyhow::{Context as _, Result, anyhow, bail};
use aws_lc_rs::hmac;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

use super::{
    Change, Config, Keys, LOCK_FILE, Readers, holds_secrets, open, read_if_there, reencrypt, seal,
    secret_files,
};

/// Comes before the name of the file and its private key, inside what is encrypted for a reader.
const KEY_HEADER: &[u8] = b"caravel-file-key-1\0";

const TOP: &str = "\
# The keys of the files with secrets, encrypted for those who can read them. Written by caravel.
# Do not delete this file: without it, nobody can open the secrets. After a merge conflict, keep the
# lines of both sides, and run `caravel secrets rekey`.
";

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Lock {
    /// The global keys that somebody confirmed.
    pub global: Readers,
    /// The hosts that somebody confirmed.
    pub hosts: Readers,
    /// For each file, a line for each reader, as [`FileKey::line`] writes it.
    pub files: BTreeMap<String, BTreeMap<String, String>>,
}

/// The parts of a line: the reader's public key, the private key of the file, encrypted for it, and the seal.
fn parts(line: &str) -> (&str, &str, &str) {
    let mut words = line.split_whitespace();
    let mut next = || words.next().unwrap_or_default();
    (next(), next(), next())
}

impl Lock {
    pub fn read(base: &Path) -> Result<Self> {
        let path = base.join(LOCK_FILE);
        let Some(bytes) = read_if_there(&path)? else {
            return Ok(Self::default());
        };
        let context = || {
            format!(
                "reading {}. Do not delete it, as it has the keys of the secrets. After a merge conflict, keep the \
                 lines of both sides",
                path.display()
            )
        };
        toml::from_str(std::str::from_utf8(&bytes).with_context(context)?).with_context(context)
    }

    pub fn text(&self) -> Result<String> {
        Ok(format!("{TOP}\n{}", toml::to_string(self)?))
    }

    /// Who can open a file now, with their public keys.
    pub fn readers(&self, file: &str) -> Readers {
        let lines = self.files.get(file).into_iter().flatten();
        lines
            .map(|(name, line)| (name.clone(), parts(line).0.to_string()))
            .collect()
    }

    /// Whether a name that loses access is still there with another key.
    pub fn has_new_key(&self, plan: &Plan, name: &str) -> bool {
        let known = self.global.contains_key(name) || self.hosts.contains_key(name);
        known && (plan.global.contains_key(name) || plan.hosts.contains_key(name))
    }

    /// Whether somebody confirmed this key under this name.
    fn knows(&self, config: &Config, name: &str, public: &str) -> bool {
        let list = match config.global.contains_key(name) {
            true => &self.global,
            false => &self.hosts,
        };
        list.get(name).is_some_and(|key| key == public)
    }

    /// Those in `readers` that somebody confirmed. Nothing is encrypted for the others before that.
    pub fn confirmed(&self, config: &Config, readers: Readers) -> Readers {
        let known = readers.into_iter();
        known
            .filter(|(name, key)| self.knows(config, name, key))
            .collect()
    }
}

/// The key pair of a file.
pub struct FileKey {
    identity: Identity,
    pub public: String,
}

impl FileKey {
    pub fn generate() -> Self {
        Self::from(Identity::generate())
    }

    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// What proves that somebody who can open the file made a reader's line.
    fn seal(&self, file: &str, name: &str, public: &str) -> String {
        let secret = self.identity.to_string();
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose_secret().as_bytes());
        let text = format!("caravel-reader-1\0{file}\0{name}\0{public}");
        hex::encode(hmac::sign(&key, text.as_bytes()))
    }

    /// The line that lets a reader open the file.
    fn line(&self, file: &str, name: &str, public: &str) -> Result<String> {
        let secret = self.identity.to_string();
        let sealed = seal(
            KEY_HEADER,
            file,
            name,
            public,
            secret.expose_secret().as_bytes(),
        )?;
        let seal = self.seal(file, name, public);
        Ok(format!("{public} {} {seal}", STANDARD.encode(sealed)))
    }

    pub fn lines(&self, file: &str, readers: &Readers) -> Result<BTreeMap<String, String>> {
        let lines = readers.iter();
        lines
            .map(|(name, public)| Ok((name.clone(), self.line(file, name, public)?)))
            .collect()
    }

    /// The key of a file, opened with one of `keys`.
    pub fn open(config: &Config, lock: &Lock, file: &str, keys: &Keys) -> Result<Self> {
        let Some(public) = config.keys.get(file) else {
            bail!(
                "{file} holds an encrypted secret, but [secrets.keys] in Caravel.toml has no key for it. Take \
                 Caravel.toml and {LOCK_FILE} from the commit in which it was encrypted, or enter it again"
            );
        };
        let mine = keys.public()?;
        let lines = lock.files.get(file).into_iter().flatten();
        let found = lines
            .map(|(_, line)| parts(line))
            .find(|(reader, ..)| mine.iter().any(|key| key == reader));
        let Some((_, sealed, _)) = found else {
            let should = config
                .readers(file)
                .is_ok_and(|readers| readers.values().any(|key| mine.contains(key)));
            let can = lock.readers(file).into_keys().collect::<Vec<_>>();
            bail!(match should {
                true => format!(
                    "your key cannot open {file} yet: Caravel.toml lets it, but that was not applied. Somebody with a \
                     global key has to run `caravel secrets rekey`"
                ),
                false => format!(
                    "your key cannot open {file}, which is for: {}",
                    can.join(", ")
                ),
            });
        };
        let damaged = || format!("the key of {file} in {LOCK_FILE} is damaged");
        let sealed = STANDARD.decode(sealed).with_context(damaged)?;
        let secret = open(KEY_HEADER, file, keys.get()?, &sealed).with_context(damaged)?;
        let secret = std::str::from_utf8(&secret).with_context(damaged)?;
        let identity: Identity = secret.parse().map_err(|_| anyhow!(damaged()))?;
        let key = Self::from(identity);
        if key.public != *public {
            bail!(
                "the key of {file} in {LOCK_FILE} does not belong to the one in Caravel.toml. After a merge, take both \
                 files from the same commit; if there was none, somebody may be trying to read what you encrypt next"
            );
        }
        Ok(key)
    }
}

impl From<Identity> for FileKey {
    fn from(identity: Identity) -> Self {
        let public = identity.to_public().to_string();
        Self { identity, public }
    }
}

/// What `rekey` will do to one file.
#[derive(Debug)]
pub struct Step {
    pub file: String,
    /// Readers gaining access, with their keys.
    pub added: Readers,
    /// Names losing access. The file then gets a new key.
    pub removed: Vec<String>,
    /// Everyone who will be able to read it.
    pub readers: Readers,
    /// The file no longer exists or has no secrets, so its key is dropped.
    pub gone: bool,
}

/// The difference between what `Caravel.toml` says and what is applied.
#[derive(Debug, Default)]
pub struct Plan {
    /// Global keys that nobody confirmed.
    pub global: Readers,
    /// Hosts that nobody confirmed.
    pub hosts: Readers,
    /// Names that are not in `Caravel.toml` any more, or have another key there.
    pub gone: Vec<String>,
    pub steps: Vec<Step>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.global.is_empty()
            && self.hosts.is_empty()
            && self.gone.is_empty()
            && self.steps.is_empty()
    }

    /// Without `keys`, the seals are not checked, as that takes somebody who can open the files.
    pub fn new(
        base: &Path,
        config: &Config,
        lock: &Lock,
        keys: Option<&BTreeMap<String, FileKey>>,
    ) -> Result<Self> {
        let new = |list: &Readers| -> Readers {
            let unknown = list
                .iter()
                .filter(|(name, key)| !lock.knows(config, name, key));
            unknown.map(|(n, k)| (n.clone(), k.clone())).collect()
        };
        let mut plan = Self {
            global: new(&config.global),
            hosts: new(&config.hosts),
            ..Self::default()
        };
        let lost = |old: &Readers, new: &Readers| -> Vec<String> {
            let lost = old.iter().filter(|(name, key)| new.get(*name) != Some(key));
            lost.map(|(name, _)| name.clone()).collect()
        };
        plan.gone = lost(&lock.global, &config.global);
        plan.gone.extend(lost(&lock.hosts, &config.hosts));

        let files: BTreeSet<&String> = config.keys.keys().chain(lock.files.keys()).collect();
        for file in files {
            // Without a public key, nothing in the file is encrypted, or `open_all` has refused it.
            if !base.join(file).exists() || !config.keys.contains_key(file) {
                plan.steps.push(Step {
                    file: file.clone(),
                    added: Readers::new(),
                    removed: vec![],
                    readers: Readers::new(),
                    gone: true,
                });
                continue;
            }
            let wanted = config.readers(file)?;
            let have = lock.readers(file);
            let is_real = |name: &str, public: &str| {
                let line = lock.files.get(file).and_then(|lines| lines.get(name));
                let key = keys.and_then(|keys| keys.get(file));
                match (line, key) {
                    (Some(line), Some(key)) => parts(line).2 == key.seal(file, name, public),
                    (line, _) => line.is_some(),
                }
            };
            let added: Readers = wanted
                .iter()
                .filter(|(name, key)| have.get(*name) != Some(key) || !is_real(name, key))
                .map(|(name, key)| (name.clone(), key.clone()))
                .collect();
            // Also those with a wrong seal, or somebody could keep their access by damaging it.
            let removed = lost(&have, &wanted);
            // Whoever is confirmed has a line everywhere, so the list of the confirmed is not right.
            for (name, key) in &added {
                if config.global.get(name) == Some(key) {
                    plan.global.insert(name.clone(), key.clone());
                }
            }
            if !added.is_empty() || !removed.is_empty() {
                plan.steps.push(Step {
                    file: file.clone(),
                    added,
                    removed,
                    readers: wanted,
                    gone: false,
                });
            }
        }
        Ok(plan)
    }

    /// Work it out: what the lock and `[secrets.keys]` will be, and the files that are encrypted again for a new key. Writes nothing.
    pub fn carry_out(
        &self,
        base: &Path,
        config: &mut Config,
        lock: &mut Lock,
        keys: &BTreeMap<String, FileKey>,
    ) -> Result<Vec<Change>> {
        let mut changes = vec![];
        for step in &self.steps {
            let file = &step.file;
            if step.gone {
                config.keys.remove(file);
                lock.files.remove(file);
                continue;
            }
            let old = keys
                .get(file)
                .with_context(|| format!("no key for {file}"))?;
            if step.removed.is_empty() {
                let new = old.lines(file, &step.added)?;
                lock.files.entry(file.clone()).or_default().extend(new);
                continue;
            }
            let new = FileKey::generate();
            let path = base.join(file);
            let before = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            changes.push(Change {
                path,
                after: reencrypt(config, file, &before, old, &new.public)?,
                before: Some(before),
            });
            lock.files
                .insert(file.clone(), new.lines(file, &step.readers)?);
            config.keys.insert(file.clone(), new.public);
        }
        lock.global = config.global.clone();
        lock.hosts = config.hosts.clone();
        Ok(changes)
    }
}

/// The keys of all files that are there, which takes a global key.
pub fn open_all(
    base: &Path,
    config: &Config,
    lock: &Lock,
    keys: &Keys,
) -> Result<BTreeMap<String, FileKey>> {
    let mut opened = BTreeMap::new();
    let there = |file: &&String| base.join(file).exists();
    for file in config.keys.keys().filter(there) {
        opened.insert(file.clone(), FileKey::open(config, lock, file, keys)?);
    }
    for file in secret_files(base)? {
        if !opened.contains_key(&file) && holds_secrets(&base.join(&file))? {
            FileKey::open(config, lock, &file, keys)?;
        }
    }
    Ok(opened)
}
