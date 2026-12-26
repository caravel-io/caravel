//! Repositories that apt and dnf install packages from.

use std::fmt::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest as _, Sha256};

use super::file::{self, File, SENSITIVE};
use super::package::{Provider, apt_get, run_ok};
use super::{Context, Resource, State};
use crate::command;
use crate::place::Place;
use crate::report::Change;

const DOWNLOAD_TIMEOUT: Option<Duration> = Some(Duration::from_secs(120));
/// Keys are a few kilobytes.
const MAX_KEY: u64 = 1024 * 1024;

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(untagged)]
pub enum Fingerprints {
    One(String),
    Several(Vec<String>),
}

/// A repository for apt or dnf to install packages from.
///
/// When it changes, the index of this repository is refreshed, so that a `Package` declared
/// next can use it. If that fails, the repository is put back as it was.
///
/// Packages must be signed, by the key in `key`. A key from a URL is trusted as it is found
/// when it is first downloaded, unless `key_fingerprint` says which key it must be. It is
/// not downloaded again until `key` or `key_fingerprint` changes.
///
/// On RHEL, every key that dnf has used is trusted for packages from any repository, and
/// stays trusted after the repository is removed. `rpm -q gpg-pubkey` lists them and
/// `rpm -e` removes one.
///
/// On Debian and Ubuntu this writes `/etc/apt/sources.list.d/<name>.sources` and
/// `/etc/apt/keyrings/<name>.gpg`. On RHEL it writes `/etc/yum.repos.d/<name>.repo` and
/// `/etc/pki/rpm-gpg/RPM-GPG-KEY-<name>`.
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
    /// Required unless `ensure = "absent"`.
    pub url: Option<String>,
    /// Public key that signs the packages: a file in the project, such as
    /// `"files/docker.asc"`, or an `https://` address. Required unless `unsigned` is set.
    pub key: Option<String>,
    /// Full fingerprint of the key, as its owner publishes it and `gpg --show-keys` prints
    /// it. The run fails if `key` holds any other key. A list allows several, for a file
    /// that holds more than one.
    #[schemars(extend("x-luau" = "string | { string }", "x-type" = "string or list of strings"))]
    pub key_fingerprint: Option<Fingerprints>,
    /// Accept packages that are not signed. Whoever controls the server, or the network if
    /// `url` is not `https`, can then run anything as root. If the repository does have a
    /// signature, apt still wants its key.
    #[serde(default)]
    pub unsigned: bool,
    /// apt only, and required there: releases to use, such as `{"trixie"}`. For a repository
    /// without releases, the directory the packages are in, ending in `/`.
    pub suites: Option<Vec<String>>,
    /// apt only: parts of the release to use, such as `{"stable"}`. Required unless the suite
    /// ends in `/`.
    pub components: Option<Vec<String>>,
    /// User who owns the files. Defaults to `"root"`.
    pub owner: Option<String>,
    /// Group of the files. Left alone if not set.
    pub group: Option<String>,
    /// Octal mode of the files. Defaults to `"0644"`, or `"0600"` for the repository's file
    /// when it is `sensitive`. On Debian and Ubuntu, apt must be able to read the key as a
    /// user of its own.
    pub mode: Option<String>,
    /// Show no diff, and record no content hashes in the report. For a `url` with a password.
    #[serde(default)]
    #[schemars(extend("x-meta" = true))]
    pub sensitive: bool,
}

/// What a `PackageRepo` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct PackageRepoHandle {
    /// The name as declared.
    name: String,
    /// The file that describes the repository.
    path: String,
    /// Whether it changed, or in check mode would change.
    changed: bool,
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
    let decoded = std::str::from_utf8(bytes).ok().and_then(dearmor);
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
    fn prepare_key(&self, provider: Provider, bytes: &[u8]) -> Result<Vec<u8>> {
        let keys = read_keys(bytes)?;
        if let Some(wanted) = self.fingerprints() {
            for Key { fingerprint, .. } in &keys {
                if !wanted.contains(fingerprint) {
                    bail!("it holds the key {fingerprint}, which is not in key_fingerprint");
                }
            }
        }
        Ok(write_keys(provider, &keys))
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
            Provider::Dnf => format!("/etc/pki/rpm-gpg/RPM-GPG-KEY-{}", self.name),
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

    /// Recorded in the repository's file, to notice when the key must be downloaded again.
    fn key_note(&self) -> Option<String> {
        let url = self.key_url()?;
        let wanted = match self.fingerprints() {
            Some(wanted) => wanted.join(" "),
            None => "any".into(),
        };
        Some(format!("# Key: {url} (fingerprint: {wanted})"))
    }

    fn repo_text(&self, provider: Provider) -> Result<String> {
        let url = self.url.as_deref().context("url is required")?;
        let mut text = String::from("# Managed by Caravel.\n");
        if let Some(note) = self.key_note() {
            writeln!(text, "{note}")?;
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
                if self.unsigned {
                    writeln!(text, "Trusted: yes")?;
                } else {
                    writeln!(text, "Signed-By: {}", key.display())?;
                }
            }
            Provider::Dnf => {
                writeln!(text, "[{0}]\nname={0}\nbaseurl={url}\nenabled=1", self.name)?;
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
            Provider::Dnf => Ok(()),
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

    /// Whether the key has to be downloaded.
    fn must_download(&self, provider: Provider) -> Result<bool> {
        let Some(note) = self.key_note() else {
            return Ok(false);
        };
        if Place::find(&self.key_path(provider))?.lstat()?.is_none() {
            return Ok(true);
        }
        let repo = read(&self.repo_path(provider))?.unwrap_or_default();
        Ok(!String::from_utf8_lossy(&repo).lines().any(|l| l == note))
    }

    fn download(&self, provider: Provider, url: &str) -> Result<Vec<u8>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("key");
        let mut command = match provider {
            // Debian has no curl unless it is installed. This fetches as apt itself does,
            // and does not follow a redirect from https to http.
            Provider::Apt => {
                let mut command = Command::new("/usr/lib/apt/apt-helper");
                command.args(["download-file", url]).arg(&path);
                command
            }
            Provider::Dnf => {
                let mut command = Command::new("curl");
                command
                    .args(["--fail", "--silent", "--show-error", "--location"])
                    .args(["--proto", "=https", "--proto-redir", "=https"])
                    .args(["--max-filesize", &MAX_KEY.to_string(), "--output"])
                    .arg(&path)
                    .args(["--", url]);
                command
            }
        };
        let output = command::run(command.env("LC_ALL", "C"), DOWNLOAD_TIMEOUT)?;
        if !output.status.success() {
            if self.sensitive {
                bail!("downloading the key failed (details hidden)");
            }
            bail!(
                "downloading the key from {url} failed: {}",
                output.explain()
            );
        }
        if std::fs::metadata(&path)?.len() > MAX_KEY {
            bail!("the key is larger than 1 MiB");
        }
        let bytes = std::fs::read(&path)?;
        self.prepare_key(provider, &bytes)
            .context("the downloaded file cannot be used as the key")
    }

    /// The file that describes the repository, which can hold a password.
    fn repo_file(&self, provider: Provider) -> Result<File> {
        let text = self.repo_text(provider)?;
        let mut file = self.file(self.repo_path(provider), Some(text.into_bytes()));
        if self.sensitive && self.mode.is_none() {
            file.mode = Some("0600".into());
        }
        Ok(file)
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
                .prepare_key(provider, &read)
                .with_context(|| format!("{key} cannot be used as the key"))?;
            bytes = Some(prepared);
        }
        Ok(Some(self.file(self.key_path(provider), bytes)))
    }

    fn refresh(&self, provider: Provider) -> Result<()> {
        match provider {
            // Only this repository, and keeping what is known of the others.
            Provider::Apt => apt_get(&[
                "-o",
                &format!(
                    "Dir::Etc::sourcelist={}",
                    self.repo_path(provider).display()
                ),
                "-o",
                "Dir::Etc::sourceparts=-",
                "-o",
                "APT::Get::List-Cleanup=0",
                "-o",
                "APT::Update::Error-Mode=any",
                "update",
            ]),
            Provider::Dnf => {
                let repo = format!("--repo={}", self.name);
                run_ok("dnf", &["-q", "-y", &repo, "makecache", "--refresh"]).map(|_| ())
            }
        }
    }
}

fn read(path: &std::path::Path) -> Result<Option<Vec<u8>>> {
    let place = Place::find(path)?;
    if !place.lstat()?.is_some_and(|m| m.is_file()) {
        return Ok(None);
    }
    let bytes =
        std::fs::read(place.path()?).with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(bytes))
}

fn mode_of(path: &std::path::Path) -> Result<Option<String>> {
    let meta = Place::find(path)?.lstat()?;
    Ok(meta.map(|m| format!("{:04o}", m.mode() & 0o7777)))
}

/// Check a file and make its changes, if any.
fn converge(file: &File, ctx: &Context) -> Result<()> {
    let changes = file.check(ctx)?;
    if !changes.is_empty() {
        file.apply(ctx, &changes)?;
    }
    Ok(())
}

fn absent(path: PathBuf) -> File {
    File {
        path,
        ensure: file::Ensure::Absent,
        ..File::default()
    }
}

impl Resource for PackageRepo {
    const TYPE: &'static str = "PackageRepo";
    type Handle = PackageRepoHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        let word = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if !self.name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !self.name.chars().all(word)
        {
            bail!(
                "name can hold letters, digits, '-', '_' and '.', got {:?}",
                self.name
            );
        }
        let permissions = File {
            ensure: match self.ensure {
                Ensure::Present => file::Ensure::Present,
                Ensure::Absent => file::Ensure::Absent,
            },
            path: "/any".into(),
            owner: self.owner.clone(),
            group: self.group.clone(),
            mode: self.mode.clone(),
            ..File::default()
        };
        permissions.validate()?;
        if self.ensure == Ensure::Absent {
            if self.url.is_some()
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
        let url = self.url.as_deref().context("url is required")?;
        if spaced(url) || !url.contains("://") {
            bail!("url must be an address such as \"https://example.org/repo\"");
        }
        for word in (self.suites.iter().flatten()).chain(self.components.iter().flatten()) {
            if spaced(word) {
                bail!("suites and components are single words, got {word:?}");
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
        let of = |file: &File| -> Result<Vec<Change>> {
            let item = file.path.display().to_string();
            Ok(file.check(ctx)?.into_iter().map(|c| c.of(&item)).collect())
        };
        let (repo_path, key_path) = (self.repo_path(provider), self.key_path(provider));
        if self.ensure == Ensure::Absent {
            let mut changes = of(&absent(repo_path))?;
            changes.extend(of(&absent(key_path))?);
            return Ok(changes);
        }
        self.check_provider(provider)?;

        let mut changes = vec![];
        if self.must_download(provider)? {
            let url = match self.sensitive {
                true => Some(SENSITIVE),
                false => self.key_url(),
            };
            let item = key_path.display().to_string();
            changes.push(Change::new("key", Value::Null, url).of(&item));
        } else {
            match self.key_file(ctx, provider) {
                Ok(Some(file)) => changes.extend(of(&file)?),
                // One from before, that nothing uses now.
                Ok(None) => changes.extend(of(&absent(key_path))?),
                // An earlier step may create it.
                Err(_) if ctx.may_be_supplied() => {
                    let item = key_path.display().to_string();
                    changes.push(Change::new("content", Value::Null, Value::Null).of(&item));
                }
                Err(e) => return Err(e),
            }
        }
        changes.extend(of(&self.repo_file(provider)?)?);
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        let provider = Provider::detect()?;
        // The differences were shown when they were found.
        let ctx = &Context {
            check: false,
            diff: false,
            base_dir: ctx.base_dir.clone(),
            pending: false,
            secrets: ctx.secrets.clone(),
            secret: ctx.secret,
        };
        let (repo_path, key_path) = (self.repo_path(provider), self.key_path(provider));
        if self.ensure == Ensure::Absent {
            converge(&absent(repo_path), ctx)?;
            converge(&absent(key_path), ctx)?;
            return Ok(State::new());
        }

        let mut key = self.key_file(ctx, provider)?;
        if self.must_download(provider)?
            && let (Some(file), Some(url)) = (&mut key, self.key_url())
        {
            file.bytes = Some(self.download(provider, url)?);
        }
        let key = key.unwrap_or_else(|| absent(key_path.clone()));
        let repo = self.repo_file(provider)?;

        let before = [
            (read(&key_path)?, mode_of(&key_path)?),
            (read(&repo_path)?, mode_of(&repo_path)?),
        ];
        let result = converge(&key, ctx)
            .and_then(|()| converge(&repo, ctx))
            .and_then(|()| self.refresh(provider));
        if let Err(e) = result {
            // Left in place, it would break every later use of the package manager, and the
            // next run would see nothing to do.
            for (path, (bytes, mode)) in [key_path, repo_path].into_iter().zip(before) {
                let old = match bytes {
                    Some(bytes) => File {
                        mode,
                        ..self.file(path, Some(bytes))
                    },
                    None => absent(path),
                };
                converge(&old, ctx).context("putting the repository back as it was")?;
            }
            if self.sensitive {
                bail!(
                    "the repository does not work, so it was put back as it was (details hidden)"
                );
            }
            return Err(e).context("the repository does not work, so it was put back as it was");
        }
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let path = self.repo_path(Provider::detect()?);
        Ok(State::from_iter([
            ("name".to_string(), json!(self.name)),
            ("path".to_string(), json!(path)),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(parameters: Value) -> Result<PackageRepo> {
        let mut all = json!({ "name": "x" });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), parameters) {
            all.extend(more);
        }
        let repo: PackageRepo = serde_json::from_value(all)?;
        repo.validate()?;
        Ok(repo)
    }

    #[test]
    fn describes_the_repository() {
        let mut fields = json!({
            "url": "https://e.org/r", "key": "https://e.org/k",
            "suites": ["a", "b"], "components": ["c"],
        });
        let apt = repo(fields.clone()).unwrap();
        assert_eq!(
            apt.repo_text(Provider::Apt).unwrap(),
            "# Managed by Caravel.\n# Key: https://e.org/k (fingerprint: any)\nTypes: deb\n\
             URIs: https://e.org/r\nSuites: a b\nComponents: c\n\
             Signed-By: /etc/apt/keyrings/x.gpg\n"
        );
        assert!(apt.check_provider(Provider::Dnf).is_err());
        fields = json!({ "url": "https://e.org/$basearch", "unsigned": true });
        let dnf = repo(fields).unwrap();
        assert_eq!(
            dnf.repo_text(Provider::Dnf).unwrap(),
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
            repo.prepare_key(Provider::Apt, keys.as_bytes()).is_ok()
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
