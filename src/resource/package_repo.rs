//! Repositories that apt and dnf install packages from.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use caravel_devkit::file::user_name;
use caravel_protocol::download::download;
use schemars::JsonSchema;
use serde::de::{Error as _, MapAccess, SeqAccess, Unexpected, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest as _, Sha256};

use super::common::{
    Ensure, MANAGED, Owner, SENSITIVE, check_name, check_permissions, download_dir, tool,
};
use super::file::{self, File};
use super::package::{Provider, STRICT, run_in_turn};
use super::{Context, Resource, Sensitive};
use crate::address::without_password;
use crate::command;
use crate::place::Place;
use crate::report::Change;
use crate::state;

const DOWNLOAD_TIMEOUT: Option<Duration> = Some(Duration::from_secs(120));
/// Keys are a few kilobytes.
const MAX_KEY: u64 = 1024 * 1024;

/// One fingerprint, or a list of them.
#[derive(JsonSchema, Debug)]
#[schemars(untagged)]
pub enum Fingerprints {
    One(String),
    Several(Vec<String>),
}

impl<'de> Deserialize<'de> for Fingerprints {
    fn deserialize<D: Deserializer<'de>>(given: D) -> Result<Self, D::Error> {
        struct Either;
        impl<'de> Visitor<'de> for Either {
            type Value = Fingerprints;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a fingerprint or a list of them")
            }

            fn visit_str<E>(self, one: &str) -> Result<Fingerprints, E> {
                Ok(Fingerprints::One(one.into()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Fingerprints, A::Error> {
                let mut all = vec![];
                while let Some(one) = seq.next_element()? {
                    all.push(one);
                }
                Ok(Fingerprints::Several(all))
            }

            // In Lua, an empty list is an empty table like any other.
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fingerprints, A::Error> {
                match map.next_key::<String>()? {
                    Some(_) => Err(A::Error::invalid_type(Unexpected::Map, &self)),
                    None => Ok(Fingerprints::Several(vec![])),
                }
            }
        }
        given.deserialize_any(Either)
    }
}

/// A repository for apt or dnf to install packages from.
///
/// When it changes, the index of this repository is refreshed, so that a `Package` declared
/// next can use it. If that fails, the repository is put back as it was.
///
/// Packages must be signed, by the key in `key`. A key from a URL is trusted as it is found
/// when it is first downloaded, unless `key_fingerprint` says which key it must be. It is
/// not downloaded again until `key` or `key_fingerprint` changes, or somebody changes the file. So
/// if its owner renews a key at the same address, delete the file, or keep the key in the project.
/// apt notices a wrong key at once, and dnf only when it installs a package.
///
/// It is an error if another file has the same repository in a way that contradicts this one: for
/// apt the same address with another key, and for dnf the same ID, which is `name`. Such a file
/// is often made by hand from the instructions of a vendor. Remove it with `File` first.
///
/// On RHEL, every key that dnf has used is trusted for packages from any repository, and
/// stays trusted after the repository is removed. `rpm -q gpg-pubkey` lists them and
/// `rpm -e` removes one. The rpm of RHEL 8 cannot check signatures made with an ed25519 key.
///
/// On Debian and Ubuntu this writes `/etc/apt/sources.list.d/<name>.sources` and
/// `/etc/apt/keyrings/<name>.gpg`. On RHEL it writes `/etc/yum.repos.d/<name>.repo` and
/// `/etc/pki/rpm-gpg/RPM-GPG-KEY-caravel-<name>`.
///
/// ```lua
/// if facts.os.family == "debian" then
///   caravel.core.PackageRepo{
///     name = "docker",
///     url = "https://download.docker.com/linux/debian",
///     suites = { "trixie" },
///     components = { "stable" },
///     key = "https://download.docker.com/linux/debian/gpg",
///   }
/// else
///   caravel.core.PackageRepo{
///     name = "docker",
///     url = "https://download.docker.com/linux/rhel/$releasever/$basearch/stable",
///     key = "https://download.docker.com/linux/rhel/gpg",
///   }
/// end
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct PackageRepo {
    /// Short name, used for the files and as the ID in dnf.
    pub name: String,
    /// Whether the repository should be there. Defaults to `"present"`. `"absent"` also
    /// removes the key file, but no packages.
    #[serde(default)]
    pub ensure: Ensure,
    /// Address of the repository. For dnf it can hold variables such as `$releasever`.
    /// Required unless `ensure = "absent"`, or `mirrorlist` or `metalink` is set. If it has a password, set `sensitive`, and `mode` to
    /// `"0600"`, as every user can read the file otherwise. Ordinary users can then not use
    /// `apt-cache` or see the repository in dnf. dnf also writes the whole address to
    /// `/var/log/dnf.log`, which every user can read.
    pub url: Option<String>,
    /// dnf only, instead of `url`: address of a list of mirrors, one of which is used. Variables work as in `url`.
    pub mirrorlist: Option<String>,
    /// dnf only, instead of `url`: address of a metalink, which is a list of mirrors that also has the checksum of the
    /// index, as Fedora and EPEL have them.
    pub metalink: Option<String>,
    /// Public key that signs the packages: a file in the project, such as
    /// `"files/docker.asc"`, or an `https://` address. Required unless `unsigned` is set.
    pub key: Option<String>,
    /// Full fingerprint of the key, as its owner publishes it and `gpg --show-keys` prints
    /// it. The run fails if `key` holds any other key. A list allows several, for a file
    /// that holds more than one.
    #[schemars(extend("x-luau" = "string | { string }", "x-type" = "string or list of strings"))]
    pub key_fingerprint: Option<Fingerprints>,
    /// Accept packages that are not signed. Whoever controls the server, or the network if
    /// `url` is not `https`, can then run anything as root.
    #[serde(default)]
    pub unsigned: bool,
    /// apt only, and required there: releases to use, such as `{"trixie"}`. For a repository
    /// without releases, the directory the packages are in, ending in `/`.
    pub suites: Option<Vec<String>>,
    /// apt only: parts of the release to use, such as `{"stable"}`. Required unless the suite
    /// ends in `/`.
    pub components: Option<Vec<String>>,
    /// apt only: architectures to get packages for, such as `{"amd64"}`. Defaults to all that the system is set up for.
    /// Set it if apt warns that the repository does not support one of them.
    pub architectures: Option<Vec<String>>,
    /// User who owns the files. Defaults to `"root"`.
    pub owner: Option<Owner>,
    /// Group of the files. Left alone if not set.
    pub group: Option<Owner>,
    /// Octal mode of the repository's file. Defaults to `"0644"`, with a warning if there is a
    /// decrypted secret in it. The key is always `"0644"`: it is public, and apt reads it as a user
    /// of its own.
    pub mode: Option<String>,
    #[serde(default)]
    pub sensitive: Sensitive,
}

/// What a `PackageRepo` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct PackageRepoHandle {
    /// The name as declared.
    name: String,
    /// The file that describes the repository.
    path: String,
}

const BEGIN: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";
const END: &str = "-----END PGP PUBLIC KEY BLOCK-----";

/// Decode the keys in a text file.
fn dearmor(text: &str) -> Option<Vec<u8>> {
    let mut keys = vec![];
    let mut rest = text;
    while let Some((_, after)) = rest.split_once(BEGIN) {
        let (block, after) = after.split_once(END)?;
        let body: String = block
            .lines()
            .map(str::trim)
            // Headers, such as "Version: 1", and the checksum.
            .filter(|l| !l.contains(':') && !l.starts_with('='))
            .collect();
        keys.extend(STANDARD.decode(body).ok()?);
        rest = after;
    }
    (!keys.is_empty()).then_some(keys)
}

/// One key, with the names, signatures and subkeys that belong to it.
struct Key {
    fingerprint: String,
    bytes: Vec<u8>,
}

/// The type and body of the first packet, and what follows it (RFC 9580, section 4.2).
fn packet(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&first, rest) = bytes.split_first()?;
    let number = |bytes: &[u8]| bytes.iter().fold(0, |n, b| (n << 8) | usize::from(*b));
    let (tag, size, length) = match first >> 6 {
        0b11 => {
            let (size, length) = match *rest.first()? {
                n @ 0..=191 => (1, usize::from(n)),
                n @ 192..=223 => (
                    2,
                    ((usize::from(n) - 192) << 8) + usize::from(*rest.get(1)?) + 192,
                ),
                255 => (5, number(rest.get(1..5)?)),
                // Sent in parts, which keys never are.
                _ => return None,
            };
            (first & 0x3f, size, length)
        }
        0b10 => {
            // The last kind has no length, and keys do not use it.
            let size = *[1, 2, 4].get(usize::from(first & 3))?;
            ((first >> 2) & 0xf, size, number(rest.get(..size)?))
        }
        _ => return None,
    };
    let (body, rest) = rest.get(size..)?.split_at_checked(length)?;
    Some((tag, body, rest))
}

fn fingerprint(body: &[u8]) -> Option<String> {
    match body.first()? {
        4 => {
            let length = u16::try_from(body.len()).ok()?.to_be_bytes();
            let hash = Sha1::new().chain_update([0x99]).chain_update(length);
            Some(hex::encode_upper(hash.chain_update(body).finalize()))
        }
        6 => {
            let length = u32::try_from(body.len()).ok()?.to_be_bytes();
            let hash = Sha256::new().chain_update([0x9b]).chain_update(length);
            Some(hex::encode_upper(hash.chain_update(body).finalize()))
        }
        _ => None,
    }
}

/// The keys in a file, which can be text or binary.
fn read_keys(bytes: &[u8]) -> Result<Vec<Key>> {
    const PUBLIC_KEY: u8 = 6;
    const SECRET_KEYS: [u8; 2] = [5, 7];
    // A comment in it need not be UTF-8.
    let text = String::from_utf8_lossy(bytes);
    if text.contains("-----BEGIN PGP PRIVATE KEY BLOCK-----") {
        bail!("it holds a private key");
    }
    let decoded = dearmor(&text);
    let mut rest = decoded.as_deref().unwrap_or(bytes);
    let mut keys: Vec<Key> = vec![];
    while !rest.is_empty() {
        let (tag, body, after) = packet(rest).context("it is not a PGP public key")?;
        if SECRET_KEYS.contains(&tag) {
            bail!("it holds a private key");
        }
        let whole = &rest[..rest.len() - after.len()];
        if tag == PUBLIC_KEY {
            let fingerprint =
                fingerprint(body).context("it is a PGP key of a kind that is not supported")?;
            let bytes = whole.to_vec();
            keys.push(Key { fingerprint, bytes });
        } else {
            let key = keys.last_mut().context("it is not a PGP public key")?;
            key.bytes.extend(whole);
        }
        rest = after;
    }
    if keys.is_empty() {
        bail!("it is not a PGP public key");
    }
    Ok(keys)
}

/// The checksum that ends a key in text form, which older versions of rpm require.
fn crc24(bytes: &[u8]) -> [u8; 3] {
    let mut crc: u32 = 0xb7_04ce;
    for byte in bytes {
        crc ^= u32::from(*byte) << 16;
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x100_0000 != 0 {
                crc ^= 0x186_4cfb;
            }
        }
    }
    let [_, a, b, c] = crc.to_be_bytes();
    [a, b, c]
}

/// Keys as the package manager wants them: binary for apt, text for dnf. Always written
/// from what was read here, so that no other program finds a different key in the file.
fn write_keys(provider: Provider, keys: &[Key]) -> Vec<u8> {
    if matches!(provider, Provider::Apt) {
        return keys.iter().flat_map(|k| k.bytes.clone()).collect();
    }
    let mut text = String::new();
    for key in keys {
        text += &format!("{BEGIN}\n\n");
        let body = STANDARD.encode(&key.bytes);
        let mut rest = body.as_str();
        while !rest.is_empty() {
            let (line, after) = rest.split_at(rest.len().min(64));
            text += &format!("{line}\n");
            rest = after;
        }
        text += &format!("={}\n{END}\n", STANDARD.encode(crc24(&key.bytes)));
    }
    text.into_bytes()
}

impl PackageRepo {
    fn key_url(&self) -> Option<&str> {
        self.key.as_deref().filter(|k| k.contains("://"))
    }

    /// Where the packages are, with what dnf calls it.
    fn address(&self) -> Result<(&'static str, &str)> {
        let given = [
            ("baseurl", &self.url),
            ("mirrorlist", &self.mirrorlist),
            ("metalink", &self.metalink),
        ];
        let mut given = (given.into_iter()).filter_map(|(what, url)| Some((what, url.as_deref()?)));
        match (given.next(), given.next()) {
            (Some(one), None) => Ok(one),
            (None, _) => bail!("url is required"),
            _ => bail!("set only one of url, mirrorlist and metalink"),
        }
    }

    /// The fingerprints to accept, without the spaces they are often shown with.
    fn fingerprints(&self) -> Option<Vec<String>> {
        let given = match self.key_fingerprint.as_ref()? {
            Fingerprints::One(one) => std::slice::from_ref(one),
            Fingerprints::Several(several) => several,
        };
        let plain = |f: &String| f.replace(' ', "").to_ascii_uppercase();
        Some(given.iter().map(plain).collect())
    }

    /// Read a key file, refusing any key that was not asked for.
    fn prepare_key(&self, bytes: &[u8]) -> Result<Vec<Key>> {
        let keys = read_keys(bytes)?;
        if let Some(wanted) = self.fingerprints() {
            for Key { fingerprint, .. } in &keys {
                if !wanted.contains(fingerprint) {
                    bail!("it holds the key {fingerprint}, which is not in key_fingerprint");
                }
            }
        }
        Ok(keys)
    }

    fn repo_path(&self, provider: Provider) -> PathBuf {
        match provider {
            Provider::Apt => format!("/etc/apt/sources.list.d/{}.sources", self.name),
            Provider::Dnf => format!("/etc/yum.repos.d/{}.repo", self.name),
        }
        .into()
    }

    fn key_path(&self, provider: Provider) -> PathBuf {
        match provider {
            Provider::Apt => format!("/etc/apt/keyrings/{}.gpg", self.name),
            Provider::Dnf => format!("/etc/pki/rpm-gpg/RPM-GPG-KEY-caravel-{}", self.name),
        }
        .into()
    }

    fn file(&self, path: PathBuf, bytes: Option<Vec<u8>>) -> File {
        File {
            path,
            bytes,
            owner: Some(self.owner.clone().unwrap_or_else(|| "root".into())),
            group: self.group.clone(),
            mode: Some(self.mode.clone().unwrap_or_else(|| "0644".into())),
            sensitive: self.sensitive,
            ..File::default()
        }
    }

    /// Recorded in the repository's file, to notice when the key must be downloaded again. The file
    /// can be read by every user, so without a password.
    fn key_note(&self) -> Option<String> {
        let url = self.key_url()?;
        let wanted = match self.fingerprints() {
            Some(wanted) => wanted.join(" "),
            None => "any".into(),
        };
        let url = without_password(url, url);
        Some(format!("# Key: {url} (fingerprint: {wanted})"))
    }

    /// `found` is what a downloaded key turned out to be.
    fn repo_text(&self, provider: Provider, found: &[String]) -> Result<String> {
        let (what, url) = self.address()?;
        let mut text = String::from(MANAGED);
        if let Some(note) = self.key_note() {
            writeln!(text, "{note}")?;
        }
        if !found.is_empty() {
            writeln!(text, "{}", found_note(found))?;
        }
        let key = self.key_path(provider);
        match provider {
            Provider::Apt => {
                let words = |list: &Option<Vec<String>>| list.clone().unwrap_or_default().join(" ");
                writeln!(text, "Types: deb\nURIs: {url}")?;
                writeln!(text, "Suites: {}", words(&self.suites))?;
                if self.components.is_some() {
                    writeln!(text, "Components: {}", words(&self.components))?;
                }
                if self.architectures.is_some() {
                    writeln!(text, "Architectures: {}", words(&self.architectures))?;
                }
                if self.unsigned {
                    writeln!(text, "Trusted: yes")?;
                } else {
                    writeln!(text, "Signed-By: {}", key.display())?;
                }
            }
            Provider::Dnf => {
                writeln!(text, "[{0}]\nname={0}\n{what}={url}\nenabled=1", self.name)?;
                if self.unsigned {
                    writeln!(text, "gpgcheck=0")?;
                } else {
                    writeln!(text, "gpgcheck=1\ngpgkey=file://{}", key.display())?;
                }
            }
        }
        Ok(text)
    }

    /// What only one of the package managers has.
    fn check_provider(&self, provider: Provider) -> Result<()> {
        match provider {
            Provider::Dnf if self.suites.is_some() || self.components.is_some() => {
                bail!("suites and components are only for apt")
            }
            Provider::Dnf if self.architectures.is_some() => {
                bail!("architectures is only for apt; dnf takes $basearch in the url")
            }
            Provider::Dnf => Ok(()),
            Provider::Apt if self.url.is_none() => {
                bail!("mirrorlist and metalink are only for dnf; apt needs a url")
            }
            Provider::Apt => {
                let suites = self.suites.as_deref().unwrap_or_default();
                if suites.is_empty() {
                    bail!("apt needs suites, such as {{\"trixie\"}}");
                }
                let flat = suites.iter().filter(|s| s.ends_with('/')).count();
                let parts = self.components.as_ref().is_some_and(|c| !c.is_empty());
                if flat != 0 && (flat != suites.len() || parts) {
                    bail!("a suite ending in / cannot have components or other suites");
                }
                if flat == 0 && !parts {
                    bail!("apt needs components, unless the suite ends in /");
                }
                Ok(())
            }
        }
    }

    /// The fingerprints of the key that was downloaded before, or `None` if it has to be downloaded:
    /// the first time, for another address, or when somebody changed the file.
    fn downloaded(&self, provider: Provider) -> Result<Option<Vec<String>>> {
        let (Some(note), Some((repo, ..)), Some((key, ..))) = (
            self.key_note(),
            read(&self.repo_path(provider))?,
            read(&self.key_path(provider))?,
        ) else {
            return Ok(None);
        };
        let repo = String::from_utf8_lossy(&repo);
        let found = match read_keys(&key) {
            Ok(keys) => prints(&keys),
            Err(_) => return Ok(None),
        };
        let as_noted = repo.lines().any(|line| line == note)
            && repo.lines().any(|line| line == found_note(&found));
        Ok(as_noted.then_some(found))
    }

    fn download(&self, url: &str) -> Result<Vec<Key>> {
        let dir = download_dir()?;
        let path = dir.path().join("key");
        let result = download(url, &path, Some(MAX_KEY), DOWNLOAD_TIMEOUT);
        if result.is_err() && self.sensitive.is_on() {
            bail!("downloading the key failed (details hidden)");
        }
        result.context("downloading the key")?;
        let bytes = std::fs::read(&path)?;
        self.prepare_key(&bytes)
            .context("the downloaded file cannot be used as the key")
    }

    /// The file that describes the repository, which can hold a password.
    fn repo_file(&self, provider: Provider, found: &[String]) -> Result<File> {
        let text = self.repo_text(provider, found)?;
        Ok(self.file(self.repo_path(provider), Some(text.into_bytes())))
    }

    /// The key file to have, if any. Its content is left alone when it comes from a URL.
    fn key_file(&self, ctx: &Context, provider: Provider) -> Result<Option<File>> {
        let Some(key) = &self.key else {
            return Ok(None);
        };
        let mut bytes = None;
        if self.key_url().is_none() {
            let path = ctx.base_dir.join(key);
            let read =
                std::fs::read(&path).with_context(|| format!("reading key {}", path.display()))?;
            let prepared = self
                .prepare_key(&read)
                .with_context(|| format!("{key} cannot be used as the key"))?;
            bytes = Some(write_keys(provider, &prepared));
        }
        Ok(Some(File {
            // Public, and apt reads it as a user that is not root.
            mode: Some("0644".into()),
            ..self.file(self.key_path(provider), bytes)
        }))
    }

    /// The files are there before the refresh, so whether it works is only known after it.
    fn refresh(&self, provider: Provider) -> Result<()> {
        match provider {
            // Only this repository, and keeping what is known of the others.
            Provider::Apt => {
                let list = self.repo_path(provider).display().to_string();
                let list = format!("Dir::Etc::sourcelist={list}");
                let only = ["-o", &list, "-o", "Dir::Etc::sourceparts=-"];
                let rest = ["-o", "APT::Get::List-Cleanup=0", "-o", STRICT, "update"];
                let out = run_in_turn("apt-get", &[&["-q"][..], &only, &rest].concat())?;
                if !out.status.success() {
                    bail!("apt-get update failed {}", out.failure());
                }
                // Only a warning for apt, but the packages would not be there.
                let said = format!("{}\n{}", out.stderr, out.stdout);
                let wrong = "component misspelt in sources.list";
                if let Some(line) = said.lines().find(|line| line.contains(wrong)) {
                    bail!("{line}");
                }
                sources_agree()
            }
            Provider::Dnf => {
                let repo = format!("--repo={}", self.name);
                // Or one that does not work is only skipped.
                let strict = "--setopt=*.skip_if_unavailable=0";
                let args = ["-q", "-y", strict, &repo, "makecache", "--refresh"];
                let out = run_in_turn("dnf", &args)?;
                if !out.status.success() {
                    bail!("dnf makecache failed {}", out.failure());
                }
                Ok(())
            }
        }
    }

    /// Whether the key file is one that Caravel wrote for this repository.
    fn has_own_key(&self, provider: Provider) -> Result<bool> {
        let repo = read(&self.repo_path(provider))?;
        let path = self.key_path(provider).display().to_string();
        Ok(repo.is_some_and(|(bytes, ..)| {
            let text = String::from_utf8_lossy(&bytes);
            text.starts_with(MANAGED) && text.lines().any(|line| line.ends_with(&path))
        }))
    }

    /// Put back what was there before, or nothing.
    fn undo(&self, ctx: &Context, before: [(PathBuf, Option<Found>); 2]) -> Result<()> {
        for (path, file) in before {
            let old = match file {
                Some((bytes, owner, mode)) => File {
                    mode: Some(mode),
                    // One that has no name any more cannot be declared.
                    owner: Some(owner.into()),
                    ..self.file(path, Some(bytes))
                },
                None => File::absent(path),
            };
            old.converge(ctx)
                .context("putting the repository back as it was")?;
        }
        Ok(())
    }
}

/// Whether apt accepts all its sources together. It refuses to do anything if two of them have the same
/// address with another key.
fn sources_agree() -> Result<()> {
    let out = run_in_turn("apt-get", &["indextargets"])?;
    if !out.status.success() {
        bail!(
            "apt cannot use it together with the other sources {}",
            out.failure()
        );
    }
    Ok(())
}

/// The content of a file, its owner, and its mode as text.
type Found = (Vec<u8>, String, String);

fn read(path: &Path) -> Result<Option<Found>> {
    let found = Place::find(path)?.read()?;
    Ok(found.map(|(meta, bytes)| {
        let mode = format!("{:04o}", meta.mode() & 0o7777);
        (bytes, user_name(meta.uid()), mode)
    }))
}

fn prints(keys: &[Key]) -> Vec<String> {
    keys.iter().map(|k| k.fingerprint.clone()).collect()
}

fn found_note(found: &[String]) -> String {
    format!("# Fingerprints: {}", found.join(" "))
}

/// The repositories that were written and not tried yet. If a run is killed in between, the next one
/// has to know, as one that does not work breaks every use of the package manager.
struct Untried {
    file: PathBuf,
    /// By name, with what is known: nothing.
    names: BTreeMap<String, ()>,
}

impl Untried {
    fn read() -> Result<Self> {
        let file = state::file(&state::dir()?, "untried-repos.json");
        let names = state::read_map(&file)?;
        Ok(Self { file, names })
    }

    fn has(&self, name: &str) -> bool {
        self.names.contains_key(name)
    }

    fn set(&mut self, name: &str, untried: bool) -> Result<()> {
        let changed = match untried {
            true => self.names.insert(name.into(), ()).is_none(),
            false => self.names.remove(name).is_some(),
        };
        if changed {
            state::write_map(&self.file, &self.names)?;
        }
        Ok(())
    }
}

/// Another file that has a repository with the same ID. dnf uses the one that it reads first, with
/// its address and its `gpgcheck`.
fn same_id(own: &Path, name: &str) -> Result<Option<PathBuf>> {
    let Some(folder) = own.parent().filter(|folder| folder.exists()) else {
        return Ok(None);
    };
    let header = format!("[{name}]");
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path == own || path.extension().is_none_or(|e| e != "repo") {
            continue;
        }
        // A link that leads nowhere has none.
        let text = fs::read(&path).unwrap_or_default();
        if String::from_utf8_lossy(&text)
            .lines()
            .any(|l| l.trim() == header)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Make rpm forget its own copies of `keys`. dnf does not replace one by a newer version of the same
/// key, such as one that is valid for longer, but imports it again if there is none.
fn forget(keys: &[String]) -> Result<()> {
    let known = command::run(
        tool("rpm").args([
            "-q",
            "gpg-pubkey",
            "--qf",
            "%{VERSION} %{NAME}-%{VERSION}-%{RELEASE}\n",
        ]),
        DOWNLOAD_TIMEOUT,
    )?;
    for line in known.stdout.lines() {
        // The version is the last part of the fingerprint.
        if let Some((id, package)) = line.split_once(' ')
            && id.len() >= 8
            && keys.iter().any(|k| k.ends_with(&id.to_ascii_uppercase()))
        {
            command::run_ok(tool("rpm").args(["-e", "--", package]), DOWNLOAD_TIMEOUT)?;
        }
    }
    Ok(())
}

impl Resource for PackageRepo {
    const TYPE: &'static str = "PackageRepo";
    type Handle = PackageRepoHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn sources(&self) -> Vec<&Path> {
        let key = self.key.iter().filter(|_| self.key_url().is_none());
        key.map(Path::new).collect()
    }

    fn writes(&self) -> Vec<PathBuf> {
        let Ok(provider) = Provider::detect() else {
            return vec![];
        };
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present if self.key.is_none() => vec![self.repo_path(provider)],
            Ensure::Present => vec![self.repo_path(provider), self.key_path(provider)],
        }
    }

    fn validate(&self) -> Result<()> {
        check_name(&self.name, "-_.")?;
        check_permissions(
            self.ensure,
            self.owner.as_ref(),
            self.group.as_ref(),
            self.mode.as_ref(),
        )?;
        if self.ensure == Ensure::Absent {
            if self.url.is_some()
                || self.mirrorlist.is_some()
                || self.metalink.is_some()
                || self.architectures.is_some()
                || self.key.is_some()
                || self.key_fingerprint.is_some()
                || self.unsigned
                || self.suites.is_some()
                || self.components.is_some()
            {
                bail!("only name can be set with ensure = \"absent\"");
            }
            return Ok(());
        }

        let spaced =
            |s: &str| s.is_empty() || s.contains(|c: char| c.is_whitespace() || c.is_control());
        let (what, url) = self.address()?;
        if spaced(url) || !url.contains("://") {
            let what = if what == "baseurl" { "url" } else { what };
            bail!("{what} must be an address such as \"https://example.org/repo\"");
        }
        if self.architectures.as_ref().is_some_and(Vec::is_empty) {
            bail!("architectures must not be empty");
        }
        for (what, words) in [
            ("suites", &self.suites),
            ("components", &self.components),
            ("architectures", &self.architectures),
        ] {
            if let Some(word) = words.iter().flatten().find(|word| spaced(word)) {
                bail!("{what} takes single words, got {word:?}");
            }
        }
        match (&self.key, self.unsigned) {
            (Some(_), true) => bail!("set only one of key and unsigned"),
            (None, false) => bail!(
                "key is required, to know that packages are genuine; to accept any package, set \
                 unsigned = true"
            ),
            _ => {}
        }
        if self.key.as_deref() == Some("") {
            bail!("key must not be empty");
        }
        if let Some(key) = self.key_url()
            && (!key.starts_with("https://") || spaced(key))
        {
            bail!("key must be an https:// address or a file in the project");
        }
        if let Some(wanted) = self.fingerprints() {
            if self.key.is_none() {
                bail!("key_fingerprint needs a key");
            }
            if wanted.is_empty() {
                bail!("key_fingerprint must not be empty");
            }
            for one in wanted {
                if ![40, 64].contains(&one.len()) || !one.bytes().all(|b| b.is_ascii_hexdigit()) {
                    bail!(
                        "key_fingerprint must be a full fingerprint, of 40 or 64 hexadecimal \
                         digits, got {one:?}"
                    );
                }
            }
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let provider = Provider::detect()?;
        let (repo_path, key_path) = (self.repo_path(provider), self.key_path(provider));
        // Before the file that says whose the key is.
        let no_key = |ctx: &Context| match self.has_own_key(provider)? {
            true => File::absent(key_path.clone()).check_as_item(ctx),
            false => Ok(vec![]),
        };
        if self.ensure == Ensure::Absent {
            let mut changes = no_key(ctx)?;
            changes.extend(File::absent(repo_path).check_as_item(ctx)?);
            return Ok(changes);
        }
        self.check_provider(provider)?;
        // In check mode, an earlier step may be about to remove it.
        if matches!(provider, Provider::Dnf)
            && !ctx.may_be_supplied()
            && let Some(other) = same_id(&repo_path, &self.name)?
        {
            bail!(
                "{} has a repository with the same ID, [{}], and dnf would use only one of them; \
                 remove it, or use another name",
                other.display(),
                self.name
            );
        }
        if ctx.secret && self.mode.is_none() {
            file::warn_if_exposed(ctx, &repo_path, 0o644);
        }

        let mut changes = vec![];
        let item = key_path.display().to_string();
        let mut found = vec![];
        let downloaded = self.downloaded(provider)?;
        if let (Some(url), None) = (self.key_url(), &downloaded) {
            let url = match self.sensitive.is_on() {
                true => SENSITIVE.to_string(),
                false => without_password(url, url),
            };
            changes.push(Change::new("key", Value::Null, url).of(&item));
        } else {
            found = downloaded.unwrap_or_default();
            match self.key_file(ctx, provider) {
                Ok(Some(file)) => changes.extend(file.check_as_item(ctx)?),
                // One from before, that nothing uses now.
                Ok(None) => changes.extend(no_key(ctx)?),
                // An earlier step may create it.
                Err(_) if ctx.may_be_supplied() => {
                    changes.push(Change::new("content", Value::Null, Value::Null).of(&item));
                }
                Err(e) => return Err(e),
            }
        }
        changes.extend(self.repo_file(provider, &found)?.check_as_item(ctx)?);
        if changes.is_empty() && Untried::read()?.has(&self.name) {
            changes.push(Change::new("index", Value::Null, "refreshed"));
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let provider = Provider::detect()?;
        let ctx = &ctx.quiet();
        let (repo_path, key_path) = (self.repo_path(provider), self.key_path(provider));
        let own_key = self.has_own_key(provider)?;
        let mut untried = Untried::read()?;
        if self.ensure == Ensure::Absent {
            if own_key {
                File::absent(key_path).converge(ctx)?;
            }
            File::absent(repo_path).converge(ctx)?;
            untried.set(&self.name, false)?;
            return Ok(());
        }

        let mut key = self.key_file(ctx, provider)?;
        let mut found = self.downloaded(provider)?.unwrap_or_default();
        if found.is_empty()
            && let (Some(file), Some(url)) = (&mut key, self.key_url())
        {
            let keys = self.download(url)?;
            found = prints(&keys);
            file.bytes = Some(write_keys(provider, &keys));
        }
        let repo = self.repo_file(provider, &found)?;

        let mut before = [read(&key_path)?, read(&repo_path)?];
        let renewed = match (&key, &before[0]) {
            (
                Some(File {
                    bytes: Some(new), ..
                }),
                Some((old, ..)),
            ) if new != old => prints(&read_keys(new)?),
            _ => vec![],
        };
        if untried.has(&self.name) {
            // What is there never worked, as far as is known.
            before = [None, None];
        }
        untried.set(&self.name, true)?;
        let result = match &key {
            Some(key) => key.converge(ctx),
            None if own_key => File::absent(key_path.clone()).converge(ctx),
            None => Ok(()),
        };
        let result = result
            .and_then(|()| repo.converge(ctx))
            .and_then(|()| self.refresh(provider));
        if let Err(e) = result {
            // Left in place, it would break every later use of the package manager, and the
            // next run would see nothing to do.
            let [key, repo] = before;
            self.undo(ctx, [(key_path, key), (repo_path, repo)])?;
            untried.set(&self.name, false)?;
            if command::interrupted() {
                bail!("interrupted, so the repository was put back as it was");
            }
            let mut why = match self.sensitive.is_on() {
                true => "(details hidden)".to_string(),
                false => format!("{e:#}"),
            };
            for address in [&self.url, &self.mirrorlist, &self.metalink, &self.key]
                .into_iter()
                .flatten()
            {
                why = without_password(&why, address);
            }
            if matches!(provider, Provider::Apt) && sources_agree().is_err() {
                bail!("apt cannot read its sources, also without this repository: {why}");
            }
            bail!("the repository does not work, so it was put back as it was: {why}");
        }
        if matches!(provider, Provider::Dnf) && !renewed.is_empty() {
            forget(&renewed)?;
        }
        untried.set(&self.name, false)?;
        Ok(())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(PackageRepoHandle {
            name: self.name.clone(),
            path: self.repo_path(Provider::detect()?).display().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::common::example;
    use super::*;

    fn repo(parameters: Value) -> Result<PackageRepo> {
        example(json!({ "name": "x" }), parameters)
    }

    #[test]
    fn describes_the_repository() {
        let mut fields = json!({
            "url": "https://e.org/r", "key": "https://e.org/k",
            "suites": ["a", "b"], "components": ["c"],
        });
        let apt = repo(fields.clone()).unwrap();
        assert_eq!(
            apt.repo_text(Provider::Apt, &["AB".into()]).unwrap(),
            "# Managed by Caravel.\n# Key: https://e.org/k (fingerprint: any)\n# Fingerprints: AB\nTypes: deb\n\
             URIs: https://e.org/r\nSuites: a b\nComponents: c\n\
             Signed-By: /etc/apt/keyrings/x.gpg\n"
        );
        assert!(apt.check_provider(Provider::Dnf).is_err());
        fields = json!({ "url": "https://e.org/$basearch", "unsigned": true });
        let dnf = repo(fields).unwrap();
        assert_eq!(
            dnf.repo_text(Provider::Dnf, &[]).unwrap(),
            "# Managed by Caravel.\n[x]\nname=x\nbaseurl=https://e.org/$basearch\nenabled=1\n\
             gpgcheck=0\n"
        );
        assert!(dnf.check_provider(Provider::Apt).is_err());
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let url = "https://e.org";
        for bad in [
            json!({}),
            json!({ "url": url }),
            json!({ "url": url, "key": "k", "unsigned": true }),
            json!({ "url": url, "key": "http://e.org/k" }),
            json!({ "url": url, "key": "k", "key_fingerprint": "94FB3242" }),
            json!({ "url": url, "key": "k", "key_fingerprint": [] }),
            json!({ "url": url, "key": "k", "key_fingerprint": {} }),
            json!({ "url": url, "key": "k", "key_fingerprint": 5 }),
            json!({ "url": url, "key": "" }),
            json!({ "url": url, "key": "k", "key_fingerprint": "g".repeat(40) }),
            json!({ "url": url, "unsigned": true, "key_fingerprint": "a".repeat(40) }),
            json!({ "url": "e.org", "key": "k" }),
            json!({ "url": "https://e.org\nTrusted: yes", "key": "k" }),
            json!({ "url": url, "key": "k", "suites": ["a b"] }),
            json!({ "url": url, "key": "k", "name": "../x" }),
            json!({ "url": url, "key": "k", "mode": "rw" }),
            json!({ "ensure": "absent", "url": url }),
        ] {
            assert!(repo(bad.clone()).is_err(), "{bad}");
        }
    }

    // Made with gpg, which also gave the fingerprints.
    const FIRST: &str = "F8F5CE11FD37BC26B2B4494C0C6E77D794FB3242";
    const SECOND: &str = "ECB66120D31695234B795FC2B7F6ECF17AD3E205";
    const FIRST_KEY: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----

mDMEay8ylhYJKwYBBAHaRw8BAQdAqrJfslx/bqrDkPinxTmV+XguixNlZBNuFTYm
AClsn8G0BnRAdGVzdIiQBBMWCAA4FiEE+PXOEf03vCaytElMDG5315T7MkIFAmsv
MpYCGwMFCwkIBwIGFQoJCAsCBBYCAwECHgECF4AACgkQDG5315T7MkLyBgEAhidX
A+PtqDs5x65wE7BaIipVBauC9HAsDPFk+KAx/L0A/RCoJy0r6Z/TO2pEDtEMLTXs
+wnR8UJ0wMLNSiK+hjQF
=BhuD
-----END PGP PUBLIC KEY BLOCK-----
";
    const SECOND_KEY: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----

mDMEay8ylhYJKwYBBAHaRw8BAQdAyE3qZEdhQoAok0UJTQ7J2D4nE/mCj+x2EUGN
nHZqLsG0BnVAdGVzdIiQBBMWCAA4FiEE7LZhINMWlSNLeV/Ct/bs8XrT4gUFAmsv
MpYCGwMFCwkIBwIGFQoJCAsCBBYCAwECHgECF4AACgkQt/bs8XrT4gWHvQEAxXot
y7cy++OTzr7HCEM2bPTILruYh2xp7DbCNFU40rMA/0Us253ySADXVH5us9uXxXmn
bzFOUOw+ObE0z0AJzZEF
=caFh
-----END PGP PUBLIC KEY BLOCK-----
";

    #[test]
    fn reads_and_writes_keys() {
        let both = format!("Two keys:\n{FIRST_KEY}\n{SECOND_KEY}");
        let keys = read_keys(both.as_bytes()).unwrap();
        let found: Vec<_> = keys.iter().map(|k| k.fingerprint.as_str()).collect();
        assert_eq!(found, [FIRST, SECOND]);
        // The text is what gpg wrote, checksum included.
        let text = write_keys(Provider::Dnf, &keys);
        assert_eq!(
            String::from_utf8(text).unwrap(),
            format!("{FIRST_KEY}{SECOND_KEY}")
        );
        // Binary, with both keys in one piece.
        let binary = write_keys(Provider::Apt, &keys);
        assert_eq!(read_keys(&binary).unwrap().len(), 2);

        let mut private = binary.clone();
        private[0] = 0x94;
        let cut = &binary[..binary.len() - 1];
        for bad in [b"".as_slice(), b"<html>", BEGIN.as_bytes(), cut, &private] {
            assert!(read_keys(bad).is_err());
        }
    }

    #[test]
    fn refuses_keys_that_were_not_asked_for() {
        let accepts = |fingerprint: Value, keys: &str| {
            let fields =
                json!({ "url": "https://e.org", "key": "k", "key_fingerprint": fingerprint });
            let repo = repo(fields).unwrap();
            repo.prepare_key(keys.as_bytes()).is_ok()
        };
        let both = format!("{FIRST_KEY}{SECOND_KEY}");
        assert!(accepts(json!(FIRST), FIRST_KEY));
        let spaced = "f8f5 ce11 fd37 bc26 b2b4  494c 0c6e 77d7 94fb 3242";
        assert!(accepts(json!(spaced), FIRST_KEY));
        assert!(!accepts(json!(FIRST), SECOND_KEY));
        assert!(!accepts(json!(FIRST), &both), "another key slipped in");
        assert!(accepts(json!([FIRST, SECOND]), &both));
    }
}
