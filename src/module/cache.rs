//! The folders with downloads: code from git in `modules`, code from a server in `packages`, and binaries in `artifacts`.
//! All are named after a hash of what they hold, so they are never changed, and can be downloaded again.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use nix::unistd::Uid;

use crate::config;

const DAY: Duration = Duration::from_secs(86400);
/// What no run has used for this long is deleted when something new is downloaded.
const UNUSED: Duration = Duration::from_secs(90 * 86400);
/// The start of the name of a download that is not complete.
const NEW: &str = ".new-";

/// Where downloads are kept.
pub fn cache() -> Result<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let folder = if let Some(dir) = config::read()?.cache_dir {
        dir
    } else if Uid::effective().is_root() {
        "/var/cache/caravel".into()
    } else if let Some(dir) = set("XDG_CACHE_HOME") {
        Path::new(&dir).join("caravel")
    } else {
        let home = std::env::home_dir().context("you have no home folder for downloads")?;
        home.join(".cache/caravel")
    };
    Ok(std::path::absolute(folder)?)
}

/// One of the folders in it, such as `modules`, which is made if it is not there.
pub fn folder(name: &str) -> Result<PathBuf> {
    let folder = cache()?.join(name);
    create(&folder)?;
    Ok(folder)
}

/// Make a folder for downloads. Others need not read modules from a private repository.
pub fn create(folder: &Path) -> Result<()> {
    (fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder))
    .with_context(|| format!("creating {}", folder.display()))
}

/// A folder for a download that is not complete yet.
pub fn new_folder(folder: &Path) -> Result<tempfile::TempDir> {
    (tempfile::Builder::new().prefix(NEW).tempdir_in(folder))
        .with_context(|| format!("creating a folder in {}", folder.display()))
}

/// Note that a run uses this, by the time of the file or folder. It may be on a file system that cannot be written to, where
/// nothing is deleted either.
pub fn used(path: &Path) {
    let now = SystemTime::now();
    if older(path, now, DAY)
        && let Ok(file) = fs::File::open(path)
    {
        let _ = file.set_modified(now);
    }
}

/// Delete what no run has used for long, and what a run left that was stopped during a download. It is no failure if that is
/// not possible, as nothing depends on it.
pub fn sweep(folder: &Path) {
    let now = SystemTime::now();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        let is_hash = [40, 64].contains(&name.len()) && name.bytes().all(|b| b.is_ascii_hexdigit());
        let old = match name.starts_with(NEW) {
            true => older(&path, now, DAY),
            // Nothing that Caravel did not put there.
            false => is_hash && older(&path, now, UNUSED),
        };
        if old {
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let _ = match is_dir {
                true => fs::remove_dir_all(&path),
                false => fs::remove_file(&path),
            };
        }
    }
}

/// Whether it was last used or changed that long ago. Not if the clock was wrong and it is from the future.
fn older(path: &Path, now: SystemTime, age: Duration) -> bool {
    let changed = path.symlink_metadata().and_then(|meta| meta.modified());
    changed.is_ok_and(|at| now.duration_since(at).is_ok_and(|found| found > age))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_nobody_uses_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        let (old, recent, binary) = ("a".repeat(40), "b".repeat(40), "c".repeat(64));
        for name in [
            &*old,
            &recent,
            ".new-old",
            ".new-now",
            "mine",
            &"d".repeat(40),
        ] {
            fs::create_dir(at(name)).unwrap();
            fs::write(at(name).join("f"), "x").unwrap();
        }
        fs::write(at(&binary), "x").unwrap();
        let age = |name: &str, days: u32| {
            let file = fs::File::open(at(name)).unwrap();
            file.set_modified(SystemTime::now() - DAY * days).unwrap();
        };
        for (name, days) in [
            (&*old, 91),
            (&recent, 89),
            (".new-old", 2),
            ("mine", 900),
            (&binary, 91),
        ] {
            age(name, days);
        }
        // This run uses it, however old it is.
        age(&"d".repeat(40), 200);
        used(&at(&"d".repeat(40)));
        sweep(dir.path());
        let mut left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, [".new-now", &recent, &"d".repeat(40), "mine"]);
    }
}
