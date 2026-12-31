//! `secrets.lock`: the private key of each file with secrets, for each of its readers.
//!
//! `Caravel.toml` says who should be able to read a file, and has its public key. A private key is
//! here once for each reader, encrypted with the reader's own key. Only `caravel secrets rekey` gives access
//! to anyone new, as that takes somebody who can open the file.
//!
//! Anybody who can change the repository can change this file and `Caravel.toml`, so nothing in them is believed that they could
//! have written:
//!
//! - The private key of a file has to fit its public key in `Caravel.toml`, and the name of the file is encrypted with it.
//! - A line has a **seal** that only somebody who can open the file could make. So a forged line shows as a new reader.
//! - Whoever has a global key puts a **mark** on their own line, which only their private key can make, once they have made the key of the
//!   file or have confirmed it in a `rekey`. Nothing is encrypted for a key without it. Otherwise somebody could put a key pair of their own in both files,
//!   and read what is encrypted next.
//! - The lists of who was confirmed have such a seal for each global key too.
//!
//! What a forged lock can do is lock people out, and hide that somebody still has access. And whoever could read a file once can put back an old state of
//! both files, with marks that were real then.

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
    /// For each global key, what proves that its owner confirmed the two lists above.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub seals: BTreeMap<String, String>,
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
}

fn hmac_of(identity: &Identity, text: &str) -> String {
    let secret = identity.to_string();
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.expose_secret().as_bytes());
    hex::encode(hmac::sign(&key, text.as_bytes()))
}

/// Whoever runs the command, with their global key.
pub struct Me {
    pub name: String,
    public: String,
    identity: Identity,
}

impl Me {
    /// The first of `keys` that is in the list.
    pub fn find(list: &Readers, keys: &Keys) -> Result<Option<Self>> {
        Ok(keys.get()?.iter().find_map(|identity| {
            let public = identity.to_public().to_string();
            let (name, _) = list.iter().find(|(_, key)| **key == public)?;
            Some(Self {
                name: name.clone(),
                public,
                identity: identity.clone(),
            })
        }))
    }

    pub fn as_reader(&self) -> Readers {
        Readers::from([(self.name.clone(), self.public.clone())])
    }

    /// What shows me later that I made or confirmed the key of a file.
    fn mark(&self, file: &str, public: &str) -> String {
        hmac_of(&self.identity, &format!("caravel-mark-1\0{file}\0{public}"))
    }

    fn seal_of_lists(&self, lock: &Lock) -> String {
        let mut text = "caravel-lists-1".to_string();
        for (kind, list) in [("global", &lock.global), ("host", &lock.hosts)] {
            for (name, public) in list {
                text += &format!("\0{kind}\0{name}\0{public}");
            }
        }
        hmac_of(&self.identity, &text)
    }

    /// Whether I made or confirmed this key of a file.
    pub fn confirmed(&self, lock: &Lock, file: &str, key: &FileKey) -> bool {
        let line = lock.files.get(file).and_then(|lines| lines.get(&self.name));
        let mark = line.and_then(|line| line.split_whitespace().nth(3));
        mark.is_some_and(|mark| mark == self.mark(file, &key.public))
    }
}

/// The keys of the files, and who opened them.
pub struct Opened {
    pub me: Me,
    pub files: BTreeMap<String, FileKey>,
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
        hmac_of(
            &self.identity,
            &format!("caravel-reader-1\0{file}\0{name}\0{public}"),
        )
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

    /// The lines of these readers. Mine gets my mark.
    pub fn lines(
        &self,
        file: &str,
        readers: &Readers,
        me: &Me,
    ) -> Result<BTreeMap<String, String>> {
        let lines = readers.iter().map(|(name, public)| {
            let mut line = self.line(file, name, public)?;
            if *name == me.name && *public == me.public {
                line = format!("{line} {}", me.mark(file, &self.public));
            }
            Ok((name.clone(), line))
        });
        lines.collect()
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
    /// Files whose key I have not confirmed, with those who can read them. Only known with keys.
    pub unconfirmed: BTreeMap<String, Readers>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.global.is_empty()
            && self.hosts.is_empty()
            && self.gone.is_empty()
            && self.steps.is_empty()
            && self.unconfirmed.is_empty()
    }

    /// Without `opened`, no seal is checked, as that takes somebody who can open the files.
    pub fn new(base: &Path, config: &Config, lock: &Lock, opened: Option<&Opened>) -> Result<Self> {
        let is_real = |file: &str, name: &str, public: &str| {
            let line = lock.files.get(file).and_then(|lines| lines.get(name));
            let key = opened.and_then(|opened| opened.files.get(file));
            match (line, key) {
                (Some(line), Some(key)) => parts(line).2 == key.seal(file, name, public),
                (line, _) => line.is_some(),
            }
        };
        // If I did not confirm the lists as they are, somebody else did, or forged them. A line in a file that I confirmed is proof too.
        let is_known = |name: &str, public: &str| {
            let Some(Opened { me, files }) = opened else {
                return true;
            };
            let sealed = lock.seals.get(&me.name) == Some(&me.seal_of_lists(lock));
            sealed
                || public == me.public
                || files.iter().any(|(file, key)| {
                    me.confirmed(lock, file, key)
                        && lock.readers(file).get(name).is_some_and(|k| k == public)
                        && is_real(file, name, public)
                })
        };
        let new = |list: &Readers| -> Readers {
            let unknown = (list.iter())
                .filter(|(name, key)| !lock.knows(config, name, key) || !is_known(name, key));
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
            let added: Readers = wanted
                .iter()
                .filter(|(name, key)| have.get(*name) != Some(key) || !is_real(file, name, key))
                .map(|(name, key)| (name.clone(), key.clone()))
                .collect();
            // Also those with a wrong seal, or somebody could keep their access by damaging it.
            let removed = lost(&have, &wanted);
            if let Some(Opened { me, files }) = opened
                && let Some(key) = files.get(file)
                && !me.confirmed(lock, file, key)
            {
                plan.unconfirmed.insert(file.clone(), have);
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
        opened: &Opened,
    ) -> Result<Vec<Change>> {
        let Opened { me, files: keys } = opened;
        let mut changes = vec![];
        for file in self.unconfirmed.keys() {
            let key = (keys.get(file)).with_context(|| format!("no key for {file}"))?;
            // Somebody who could not read the secrets could only have put others in their place, or left some that do not open.
            reencrypt(config, file, &fs::read(base.join(file))?, key, &key.public)?;
            let mine = key.lines(file, &me.as_reader(), me)?;
            lock.files.entry(file.clone()).or_default().extend(mine);
        }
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
                let new = old.lines(file, &step.added, me)?;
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
                .insert(file.clone(), new.lines(file, &step.readers, me)?);
            config.keys.insert(file.clone(), new.public);
        }
        lock.global = config.global.clone();
        lock.hosts = config.hosts.clone();
        lock.seals
            .retain(|name, _| config.global.contains_key(name));
        if config.global.get(&me.name) == Some(&me.public) {
            lock.seals.insert(me.name.clone(), me.seal_of_lists(lock));
        }
        Ok(changes)
    }
}

/// The keys of all files that are there, which takes a global key.
pub fn open_all(base: &Path, config: &Config, lock: &Lock, keys: &Keys, me: Me) -> Result<Opened> {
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
    Ok(Opened { me, files: opened })
}
