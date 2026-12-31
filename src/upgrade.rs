//! Changing to another version of Caravel, which the server of this host has.
//!
//! The server only has the packages. This host checks the signature of the people who make Caravel, whoever asks for the upgrade, and only
//! goes back to an older version if somebody names it.
//! See `docs/dev/SERVER_SECURITY.md`.

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::replace::{Program, private_folder, read_release};
use caravel_protocol::signed::Version;
use nix::unistd::Uid;

use crate::config;
use crate::output;
use crate::state::{self, Lock};
use crate::uplink::releases::Releases;

/// The version of this program.
pub const OWN: &str = env!("CARGO_PKG_VERSION");

fn remove_if_there(result: std::io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Change to this version, or to the newest that the server has. Only a version that somebody names can be older than this one.
pub fn run(wanted: Option<&str>) -> Result<bool> {
    let state = state::dir()?;
    let server = config::read()?.server.context(
        "the package comes from a caravel-server, and there is no [server] in the settings",
    )?;
    let named = wanted.map(Version::for_host).transpose()?;
    if named.is_some_and(|version| version.to_string() == OWN) {
        say!("this is version {OWN} already");
        return Ok(true);
    }
    // Without root it would only fail once everything is there.
    if !Uid::effective().is_root() {
        bail!("this needs root; use sudo");
    }
    let _lock = Lock::take(&state, "caravel is changing to another version")?;
    // Always the same folder, so that what an interrupted try left goes away.
    let folder = state::file(&state, "upgrade");
    remove_if_there(fs::remove_dir_all(&folder), &folder)?;
    private_folder(&folder)?;
    let result = change(&folder, &Releases::open(&state, &server)?, named);
    remove_if_there(fs::remove_dir_all(&folder), &folder)?;
    match result.with_context(|| format!("this is still version {OWN}"))? {
        Some(version) => say!("changed from version {OWN} to {version}"),
        None => say!("this is version {OWN} already, and the server has no newer one"),
    }
    Ok(true)
}

/// Returns the new version, if there is one.
fn change(folder: &Path, releases: &Releases, named: Option<Version>) -> Result<Option<Version>> {
    let path = std::env::current_exe().context("finding caravel itself")?;
    let mut ready: Vec<OsString> = ["agent", "ready"].map(OsString::from).into();
    if let Some(chosen) = config::chosen() {
        ready.extend(["--config".into(), chosen.into()]);
    }
    let program = Program {
        name: "caravel",
        path: &path,
        ready,
    };
    let kind = program.kind()?;
    let version = match named {
        Some(version) => version,
        None => {
            let newest = releases.newest(&folder.join("newest"))?;
            if newest <= Version::parse(OWN)? {
                return Ok(None);
            }
            newest
        }
    };
    let get = |name: &str, most: u64, to: &Path| releases.get(version, name, most, to);
    let release = read_release(folder, get)?;
    // An old release is signed too.
    if release.version != version {
        bail!("the server sent version {} instead", release.version);
    }
    program.change_to(&release, kind, folder, get)?;
    Ok(Some(version))
}

/// `caravel agent ready`, which another version runs before it installs this one.
pub fn ready() -> Result<bool> {
    config::read()?;
    output::data(format!("caravel {OWN}\n").as_bytes())?;
    Ok(true)
}
