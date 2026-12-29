//! Keeps the binaries of modules in Rust, which come from a release or from a server.
//!
//! `caravel module add` downloads those for all systems once, and writes the hashes to `Caravel.lock`. A host downloads
//! only its own. Nothing here runs one, and nobody gets the path of one whose hash is not the one in `Caravel.lock`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::{check_sha256, sha256_of};
use caravel_protocol::release::{LIMIT, Release};

use super::git::cache;
use super::program::trusted;

/// Download the binaries for all systems that are not here yet, and return the SHA-256 of each.
pub fn artifacts(release: &Release) -> Result<BTreeMap<String, String>> {
    let folder = folder()?;
    let artifacts = release.list()?;
    for (system, sha256) in &artifacts {
        // One that is here already need not be downloaded again.
        if sha256_of(&folder.join(sha256)).is_ok_and(|found| found == *sha256) {
            continue;
        }
        keep(&folder, sha256, |to| release.get_binary(system, LIMIT, to))
            .with_context(|| format!("the binary for {system} of the release {}", release.tag))?;
    }
    Ok(artifacts)
}

/// The binary for `system`, which is downloaded if it is not there yet. `base` is the folder of the
/// module.
pub fn program(release: &Release, base: &Path, system: &str, sha256: &str) -> Result<PathBuf> {
    kept(base, sha256, |to| release.get_binary(system, LIMIT, to))
        .with_context(|| format!("the binary for {system} of the release {}", release.tag))
}

/// The binary with this hash, which `get` downloads if it is not here yet. `base` is the folder of its module.
pub fn kept(base: &Path, sha256: &str, get: impl Fn(&Path) -> Result<()>) -> Result<PathBuf> {
    check_sha256(Some(sha256))?;
    let folder = folder()?;
    let path = folder.join(sha256);
    if path.symlink_metadata().is_ok() {
        trusted(&[base, &folder, &path])?;
        if sha256_of(&path)? == sha256 {
            return Ok(path);
        }
        // Damaged, as nobody else can write there.
    }
    keep(&folder, sha256, get)?;
    trusted(&[base, &folder, &path])?;
    Ok(path)
}

/// Download a binary, and keep it in `folder` under its hash if that is right.
fn keep(folder: &Path, sha256: &str, get: impl Fn(&Path) -> Result<()>) -> Result<()> {
    let new = new_folder(folder)?;
    let path = new.path().join("binary");
    get(&path)?;
    let found = sha256_of(&path)?;
    if !found.eq_ignore_ascii_case(sha256) {
        bail!(
            "it was replaced after its hash was written down, so it is not run: its sha256 is {found}, \
             not {sha256}"
        );
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    fs::File::open(&path)?.sync_all()?;
    let to = folder.join(sha256);
    fs::rename(&path, &to).with_context(|| format!("creating {}", to.display()))
}

/// Where binaries are kept, each named after its hash.
fn folder() -> Result<PathBuf> {
    let folder = cache()?.join("artifacts");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .with_context(|| format!("creating {}", folder.display()))?;
    Ok(folder)
}

pub fn new_folder(folder: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".new-")
        .tempdir_in(folder)
        .with_context(|| format!("creating a folder in {}", folder.display()))
}
