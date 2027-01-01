//! Looking for a newer `caravel-server`, and changing to it. Read "The server upgrades itself" in `docs/dev/SERVER_SECURITY.md` first.
//!
//! What installs runs as root, and takes nothing from the server but that it should begin.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::download;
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
/// Nothing takes longer, so what began before that was interrupted. `TimeoutStartSec` of the unit is the same.
const LONGEST: time::Duration = time::Duration::minutes(40);
/// For one file. There are three: the list, its signature and the package, and then the package manager needs time too.
const ONE_FILE: Duration = Duration::from_secs(600);
/// By then, systemd has started the upgrade, which begins by removing the request.
const MOMENT: Duration = Duration::from_secs(60);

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
    /// Whether one was asked for, and systemd did not start it.
    pub is_stuck: bool,
    pub last: Option<Last>,
}

impl Here {
    pub fn look() -> Self {
        let possible = std::env::var_os("NOTIFY_SOCKET").is_some()
            && Path::new(UNIT).exists()
            && !MASKS.iter().any(|mask| is_masked(Path::new(mask)));
        Self::of(possible, Path::new(REQUEST), Path::new(FOLDER))
    }

    fn of(possible: bool, request: &Path, folder: &Path) -> Self {
        let text = fs::read_to_string(folder.join("last.json"));
        let last: Option<Last> = text.ok().and_then(|text| serde_json::from_str(&text).ok());
        let runs = last.as_ref().is_some_and(Last::is_going);
        let waits = request.exists();
        let is_stuck = waits && !runs && is_old(request);
        Self {
            possible,
            going: runs || waits && !is_stuck,
            is_stuck,
            last,
        }
    }
}

impl Here {
    /// Whether the last one began and never came to an end.
    pub fn was_interrupted(&self) -> bool {
        (self.last.as_ref()).is_some_and(|last| !last.is_over && !last.is_going())
    }
}

impl Last {
    fn is_going(&self) -> bool {
        !self.is_over && OffsetDateTime::now_utc() - self.began < LONGEST
    }
}

/// Whether systemd should have seen this request by now.
fn is_old(request: &Path) -> bool {
    let made = fs::symlink_metadata(request).and_then(|meta| meta.modified());
    made.is_ok_and(|made| made.elapsed().is_ok_and(|age| age > MOMENT))
}

fn is_masked(unit: &Path) -> bool {
    fs::read_link(unit).is_ok_and(|to| to == Path::new("/dev/null"))
}

/// Have systemd start the upgrade.
pub fn request() -> Result<()> {
    request_at(Path::new(REQUEST))
}

fn request_at(request: &Path) -> Result<()> {
    // Another try begins anew.
    if is_old(request) {
        let _ = fs::remove_file(request);
    }
    match File::create_new(request) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => {
            Err(e).with_context(|| format!("creating {}", request.display()))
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
    download(
        &format!("{LATEST}/{name}"),
        &file,
        Some(most),
        Some(ONE_FILE),
    )?;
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

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn the_page_knows_each_way_that_an_upgrade_can_end() {
        let dir = tempfile::tempdir().unwrap();
        let (request, folder) = (dir.path().join("upgrade"), dir.path());
        let look = || {
            let here = Here::of(true, &request, folder);
            (here.going, here.is_stuck)
        };
        let began = |minutes: i64, is_over: bool| {
            let last = Last {
                began: OffsetDateTime::now_utc() - time::Duration::minutes(minutes),
                from: OWN.into(),
                to: None,
                error: None,
                is_over,
            };
            keep(folder, &last).unwrap();
        };
        let age = |seconds: u64| {
            let made = SystemTime::now() - Duration::from_secs(seconds);
            let file = File::options().write(true).open(&request).unwrap();
            file.set_modified(made).unwrap();
        };
        assert_eq!(look(), (false, false), "there was none");
        request_at(&request).unwrap();
        assert_eq!(look(), (true, false), "systemd is about to start it");
        age(120);
        assert_eq!(look(), (false, true), "systemd did not start it");
        request_at(&request).unwrap();
        assert_eq!(look(), (true, false), "asked for again");
        age(120);
        began(1, false);
        assert_eq!(look(), (true, false), "another one runs");
        fs::remove_file(&request).unwrap();
        assert_eq!(look(), (true, false), "it runs");
        began(1, true);
        assert_eq!(look(), (false, false), "it is over");
        began(41, false);
        assert_eq!(look(), (false, false), "it was interrupted");
        assert!(Here::of(true, &request, folder).was_interrupted());
        began(1, true);
        assert!(!Here::of(true, &request, folder).was_interrupted());
    }

    #[test]
    fn the_downloads_fit_in_the_time_of_an_upgrade() {
        let unit = include_str!("../../packaging/server/caravel-server-upgrade.service");
        let minutes = LONGEST.whole_minutes();
        assert!(unit.contains(&format!("\nTimeoutStartSec={minutes}min\n")));
        assert!(ONE_FILE * 3 < LONGEST.unsigned_abs());
    }
}
