//! Looking for a newer `caravel-server`, and changing to it. Read "The server upgrades itself" in `docs/dev/SERVER_SECURITY.md` first.
//!
//! What installs runs as root, and takes nothing from the server but that it should begin.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::{TIMEOUT, download};
use caravel_protocol::output::create_file;
use caravel_protocol::replace::{Program, private_folder, read_release};
use caravel_protocol::say;
use caravel_protocol::signed::{Release, Version};
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::releases::LATEST;

pub const OWN: &str = env!("CARGO_PKG_VERSION");
/// The server makes this file, and systemd starts the upgrade. `caravel-server-upgrade.path` has the same name.
const REQUEST: &str = "/run/caravel-server/upgrade";
/// Of root. The server can read how it went.
const FOLDER: &str = "/var/lib/caravel-server-upgrade";
const UNIT: &str = "/usr/lib/systemd/system/caravel-server-upgrade.path";
/// Where `systemctl mask` puts a link to `/dev/null`, with `--runtime` in the second.
const MASKS: [&str; 2] = [
    "/etc/systemd/system/caravel-server-upgrade.path",
    "/run/systemd/system/caravel-server-upgrade.path",
];
/// Nothing takes longer, so what began before that was interrupted.
const LONGEST: time::Duration = time::Duration::minutes(40);

/// The last upgrade.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Last {
    #[serde(with = "time::serde::rfc3339")]
    pub began: OffsetDateTime,
    pub from: String,
    /// The version that it changed to. None if there was no newer one, or if it failed.
    pub to: Option<String>,
    pub error: Option<String>,
    pub is_over: bool,
}

/// What the page can say about upgrades here.
pub struct Here {
    /// Whether the server can be upgraded by a click: it runs by systemd, with the unit for it.
    pub possible: bool,
    pub going: bool,
    pub last: Option<Last>,
}

impl Here {
    pub fn look() -> Self {
        let text = fs::read_to_string(Path::new(FOLDER).join("last.json"));
        let last: Option<Last> = text.ok().and_then(|text| serde_json::from_str(&text).ok());
        let runs = |last: &Last| !last.is_over && OffsetDateTime::now_utc() - last.began < LONGEST;
        Self {
            possible: std::env::var_os("NOTIFY_SOCKET").is_some()
                && Path::new(UNIT).exists()
                && !MASKS.iter().any(|mask| is_masked(Path::new(mask))),
            going: Path::new(REQUEST).exists() || last.as_ref().is_some_and(runs),
            last,
        }
    }
}

fn is_masked(unit: &Path) -> bool {
    fs::read_link(unit).is_ok_and(|to| to == Path::new("/dev/null"))
}

/// Have systemd start the upgrade.
pub fn request() -> Result<()> {
    match File::create_new(REQUEST) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => {
            Err(e).with_context(|| format!("creating {REQUEST}"))
        }
        _ => Ok(()),
    }
}

/// Get a file of the newest release.
fn get(name: &str, most: u64, to: &Path) -> Result<()> {
    // `download` measures the folder of the file, so each has its own. Not `with_extension`, which is the same for a list and its signature.
    let folder = to.with_file_name(format!("{name}.part"));
    private_folder(&folder)?;
    let file = folder.join(name);
    download(&format!("{LATEST}/{name}"), &file, Some(most), TIMEOUT)?;
    fs::rename(&file, to).with_context(|| format!("moving {name}"))
}

/// The newest release that is published, if it is newer than this program. Its signature was checked.
fn newer(folder: &Path) -> Result<Option<Release>> {
    let release = read_release(folder, get).context("looking for the newest version")?;
    Ok((release.version > Version::parse(OWN)?).then_some(release))
}

/// The version that this server could change to.
pub fn look() -> Result<Option<Version>> {
    let folder = tempfile::TempDir::new().context("making a temporary folder")?;
    Ok(newer(folder.path())?.map(|release| release.version))
}

/// `caravel-server upgrade`, by hand or by the systemd unit.
pub fn run(settings: &Path, requested: bool) -> Result<()> {
    if !Uid::effective().is_root() {
        bail!("this needs root; use sudo");
    }
    if requested {
        // First, so that systemd does not start this again and again. It is never opened, as the server made it.
        fs::remove_file(REQUEST).with_context(|| format!("removing {REQUEST}"))?;
    }
    let folder = Path::new(FOLDER);
    let made = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(folder);
    made.with_context(|| format!("creating {FOLDER}"))?;
    let lock = File::create(folder.join("lock")).context("creating a lock")?;
    if lock.try_lock().is_err() {
        bail!("another upgrade is going on");
    }
    let mut last = Last {
        began: OffsetDateTime::now_utc(),
        from: OWN.into(),
        to: None,
        error: None,
        is_over: false,
    };
    keep(folder, &last)?;
    let result = change(folder, settings);
    last.is_over = true;
    match &result {
        Ok(to) => last.to = to.map(|version| version.to_string()),
        Err(e) => last.error = Some(format!("{e:#}")),
    }
    keep(folder, &last)?;
    match result? {
        Some(version) => say!("changed from {OWN} to {version}"),
        None => say!("unchanged: {OWN} is the newest version"),
    }
    Ok(())
}

/// Everybody can read it. It says which version is installed, which every user can find out.
fn keep(folder: &Path, last: &Last) -> Result<()> {
    let (new, file) = (folder.join("last.new"), folder.join("last.json"));
    let _ = fs::remove_file(&new);
    create_file(&new, &serde_json::to_vec_pretty(last)?, 0o644)?;
    fs::set_permissions(&new, fs::Permissions::from_mode(0o644))?;
    fs::rename(&new, &file).with_context(|| format!("writing {}", file.display()))
}

fn change(folder: &Path, settings: &Path) -> Result<Option<Version>> {
    // Not in /tmp, from which some systems run nothing.
    let folder = tempfile::TempDir::new_in(folder).context("making a temporary folder")?;
    let path: PathBuf = std::env::current_exe().context("finding caravel-server itself")?;
    let program = Program {
        name: "caravel-server",
        path: &path,
        ready: vec!["ready".into(), "--config".into(), settings.into()],
    };
    let kind = program.kind()?;
    let Some(release) = newer(folder.path())? else {
        return Ok(None);
    };
    program.change_to(&release, kind, folder.path(), get)?;
    Ok(Some(release.version))
}
