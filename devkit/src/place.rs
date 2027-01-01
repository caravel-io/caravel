//! Paths that other users can influence, handled safely as root.
//!
//! The kernel follows symbolic links in the directories of a path. If a user owns one of
//! those directories, they can replace it with a link and so choose where root writes: with
//! `/home/ann/app` a link to `/etc`, managing `/home/ann/app/x` changes `/etc/x`.
//! [`Place::find`] therefore walks to the directory of a path one step at a time, following
//! only links that a trusted user made, and holds that directory open. Working through
//! [`Place::path`] then stays in it, whatever happens to the path meanwhile.
//!
//! That needs `/proc`. Without it, as on macOS, the walk is the same but the directory is
//! not held, so a user quick enough to swap it during a run is not stopped.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read as _};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use nix::unistd::Uid;

/// As many links as Linux itself follows.
const MAX_LINKS: usize = 40;

/// A directory reached by a safe walk.
struct Dir {
    /// Where it is, without links.
    real: PathBuf,
    /// Keeps the directory in place, where that is possible.
    held: Option<File>,
}

impl Dir {
    fn root() -> Result<Self> {
        Self::open(Path::new("/"), PathBuf::from("/"))
    }

    /// Open the directory at `path`, failing if it is a link. `real` is its name.
    fn open(path: &Path, real: PathBuf) -> Result<Self> {
        #[cfg(target_os = "linux")]
        if Path::new("/proc/self/fd").is_dir() {
            use nix::libc::{O_DIRECTORY, O_NOFOLLOW, O_PATH};
            // O_PATH needs no permission to list the directory.
            let held = fs::OpenOptions::new()
                .read(true)
                .custom_flags(O_PATH | O_DIRECTORY | O_NOFOLLOW)
                .open(path)
                .with_context(|| format!("opening {}", real.display()))?;
            return Ok(Self {
                real,
                held: Some(held),
            });
        }
        let _ = path;
        Ok(Self { real, held: None })
    }

    /// A path to `name` in this directory.
    fn join(&self, name: &OsStr) -> PathBuf {
        match &self.held {
            Some(held) => Path::new("/proc/self/fd")
                .join(held.as_raw_fd().to_string())
                .join(name),
            None => self.real.join(name),
        }
    }

    fn metadata(&self) -> std::io::Result<Metadata> {
        match &self.held {
            Some(held) => held.metadata(),
            None => fs::symlink_metadata(&self.real),
        }
    }
}

fn trusted(uid: u32) -> bool {
    uid == 0 || uid == Uid::effective().as_raw()
}

/// Whether nobody but root and the user running Caravel can have put `link` in `dir`.
fn trusted_link(dir: &Metadata, link: &Metadata) -> bool {
    let anyone_can_move_files = dir.mode() & 0o1002 == 0o002;
    trusted(link.uid()) && trusted(dir.uid()) && !anyone_can_move_files
}

/// Where a declared path leads.
pub struct Place {
    declared: PathBuf,
    /// The directory the path is in; `None` if it does not exist.
    dir: Option<Dir>,
}

impl Place {
    /// `path` must be absolute, without `..`.
    pub fn find(path: &Path) -> Result<Self> {
        let place = |dir| Self {
            declared: path.to_path_buf(),
            dir,
        };
        // The directories walked so far, so that `..` in a link can go back.
        let mut walked = vec![Dir::root()?];
        // What is left to walk, last part first.
        let mut left: Vec<OsString> = vec![];
        let push = |left: &mut Vec<OsString>, path: &Path| {
            let parts = path.components().rev().filter_map(|c| match c {
                Component::Normal(name) => Some(name.to_os_string()),
                Component::ParentDir => Some("..".into()),
                _ => None,
            });
            left.extend(parts);
        };
        push(&mut left, path.parent().unwrap_or(Path::new("/")));

        let mut links = 0;
        while let Some(name) = left.pop() {
            if name == ".." {
                if walked.len() > 1 {
                    walked.pop();
                }
                continue;
            }
            let here = walked.last().context("no directory")?;
            let (step, real) = (here.join(&name), here.real.join(&name));
            let meta = match fs::symlink_metadata(&step) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(place(None)),
                Err(e) => return Err(e).with_context(|| format!("inspecting {}", real.display())),
            };
            if meta.is_symlink() {
                if !trusted_link(&here.metadata()?, &meta) {
                    bail!(
                        "{} is a symlink that another user could have made, so it is not \
                         followed; declare the path it leads to instead",
                        real.display()
                    );
                }
                links += 1;
                if links > MAX_LINKS {
                    bail!("too many symlinks in {}", path.display());
                }
                let target = fs::read_link(&step)
                    .with_context(|| format!("reading the link {}", real.display()))?;
                if target.is_absolute() {
                    walked.truncate(1);
                }
                push(&mut left, &target);
            } else if meta.is_dir() {
                walked.push(Dir::open(&step, real)?);
            } else {
                bail!("{} is not a directory", real.display());
            }
        }
        Ok(place(walked.pop()))
    }

    /// Where the folder at `path` really is, also if `path` itself is a link to it. `None` if there is nothing.
    pub fn folder(path: &Path) -> Result<Option<PathBuf>> {
        // Any name in it leads to the folder, by a safe walk.
        Ok(Self::find(&path.join("any"))?.dir.map(|dir| dir.real))
    }

    /// A path whose directory is still to be made, whatever is there now.
    pub fn missing(path: &Path) -> Self {
        Self {
            declared: path.to_path_buf(),
            dir: None,
        }
    }

    /// The path as declared, for messages and for other programs.
    pub fn declared(&self) -> &Path {
        &self.declared
    }

    /// The path without symlinks among its directories, so that a file has one name. As declared if
    /// its directory does not exist.
    pub fn real(&self) -> PathBuf {
        match (&self.dir, self.declared.file_name()) {
            (Some(dir), Some(name)) => dir.real.join(name),
            _ => self.declared.clone(),
        }
    }

    /// Whether the directory the path is in exists.
    pub fn has_parent(&self) -> bool {
        self.dir.is_some()
    }

    /// The path to work with. Only valid in this process, while `self` exists.
    pub fn path(&self) -> Result<PathBuf> {
        let Some(name) = self.declared.file_name() else {
            return Ok(self.declared.clone());
        };
        Ok(self.dir()?.join(name))
    }

    /// The directory the path is in, to work with like [`Place::path`].
    pub fn parent(&self) -> Result<PathBuf> {
        Ok(self.dir()?.join(OsStr::new(".")))
    }

    fn dir(&self) -> Result<&Dir> {
        self.dir.as_ref().with_context(|| {
            let parent = self.declared.parent().unwrap_or(Path::new("/"));
            format!("parent directory {} does not exist", parent.display())
        })
    }

    /// Whether nobody but root and the user running Caravel can have made `link`, which is at this
    /// path.
    pub fn trusts(&self, link: &Metadata) -> Result<bool> {
        Ok(trusted_link(&self.dir()?.metadata()?, link))
    }

    /// The metadata and content of a file, or `None` if there is nothing. Anything else,
    /// such as a symlink, is an error.
    pub fn read(&self) -> Result<Option<(Metadata, Vec<u8>)>> {
        let path = self.declared.display();
        let Some(meta) = self.lstat()? else {
            return Ok(None);
        };
        if meta.is_symlink() {
            bail!("{path} is a symlink; declare its target instead, or remove it");
        }
        if !meta.is_file() {
            bail!("{path} is not a file");
        }
        let mut file = self.open()?;
        let mut content = vec![];
        file.read_to_end(&mut content)
            .with_context(|| format!("reading {path}"))?;
        // Of what was read, as it may have been replaced since.
        Ok(Some((file.metadata()?, content)))
    }

    /// Open the file at this path to read it. Never a link, or a pipe that nobody writes to, which a
    /// user can have put there a moment ago: what a link leads to may be private, and what root
    /// reads often ends up in a file of that user again.
    pub fn open(&self) -> Result<File> {
        let path = self.declared.display();
        let flags = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK;
        let mut options = fs::OpenOptions::new();
        let file = options.read(true).custom_flags(flags).open(self.path()?);
        let file = file.with_context(|| format!("reading {path}"))?;
        if !file.metadata()?.is_file() {
            bail!("{path} is not a file");
        }
        Ok(file)
    }

    /// Metadata of the path itself, not of what it links to, or `None` if missing.
    pub fn lstat(&self) -> Result<Option<Metadata>> {
        if !self.has_parent() {
            return Ok(None);
        }
        match fs::symlink_metadata(self.path()?) {
            Ok(meta) => Ok(Some(meta)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("inspecting {}", self.declared.display())),
        }
    }
}

/// A temporary folder beside a declared path, which no other user can look into or replace, also if they own the
/// folder that it is in. It is deleted with everything in it.
///
/// Its name alone is not safe: who owns the folder around it can rename it, and put a link to somewhere else in its place.
/// So it is held open, like the folder of a [`Place`].
pub struct PrivateDir {
    dir: Dir,
    /// Where it was made. Only good for taking the empty folder away.
    at: PathBuf,
    is_gone: bool,
}

impl PrivateDir {
    /// Make one beside `place`, with a name that begins with `prefix`.
    pub fn beside(place: &Place, prefix: &OsStr) -> Result<Self> {
        let parent = place.parent()?;
        let shown = || format!("making a folder beside {}", place.declared.display());
        let made = tempfile::Builder::new()
            .prefix(prefix)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(&parent)
            .with_context(shown)?;
        // From here on, it is only deleted through what is held.
        let at = made.keep();
        let real = place
            .real()
            .with_file_name(at.file_name().unwrap_or_default());
        let dir = Dir::open(&at, real).with_context(shown)?;
        let folder = Self {
            dir,
            at,
            is_gone: false,
        };
        // It could have been replaced before it was opened, but only by something that is not new.
        let meta = folder.dir.metadata()?;
        let is_ours = meta.uid() == Uid::effective().as_raw()
            && meta.mode() & 0o777 == 0o700
            && fs::read_dir(folder.path())?.next().is_none();
        if !is_ours {
            // Nothing in it is ours to delete.
            let mut folder = folder;
            folder.is_gone = true;
            bail!(
                "another user replaced a temporary folder beside {}",
                place.declared.display()
            );
        }
        Ok(folder)
    }

    /// The path to work with. Only valid in this process, while `self` exists.
    pub fn path(&self) -> PathBuf {
        self.dir.join(OsStr::new("."))
    }

    /// Delete it, and say if that fails.
    pub fn close(mut self) -> Result<()> {
        self.delete()
    }

    fn delete(&mut self) -> Result<()> {
        if std::mem::replace(&mut self.is_gone, true) {
            return Ok(());
        }
        for entry in fs::read_dir(self.path())? {
            let entry = entry?;
            match entry.file_type()?.is_dir() {
                true => fs::remove_dir_all(entry.path())?,
                false => fs::remove_file(entry.path())?,
            }
        }
        match fs::remove_dir(&self.at) {
            // Somebody moved it. It is empty now.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(()),
            done => Ok(done?),
        }
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = self.delete();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn a_private_folder_stays_the_same_when_it_is_moved_away() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let victim = base.join("victim");
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join("mine"), "").unwrap();
        let place = Place::find(&base.join("app")).unwrap();
        let folder = PrivateDir::beside(&place, OsStr::new(".new-")).unwrap();
        let named = |prefix: &str| {
            let entries = fs::read_dir(&base).unwrap().map(|e| e.unwrap().path());
            let fits = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().starts_with(prefix);
            entries.filter(fits).collect::<Vec<_>>()
        };
        let at = named(".new-").remove(0);
        assert_eq!(fs::metadata(&at).unwrap().mode() & 0o777, 0o700);
        if folder.dir.held.is_none() {
            return;
        }
        fs::rename(&at, base.join("gone")).unwrap();
        symlink(&victim, &at).unwrap();
        fs::create_dir(folder.path().join("sub")).unwrap();
        fs::write(folder.path().join("file"), "").unwrap();
        assert!(base.join("gone/file").exists());
        folder.close().unwrap();
        // What the link leads to is as it was, and nothing of ours is left in the other.
        assert_eq!(fs::read_dir(&victim).unwrap().count(), 1);
        assert_eq!(fs::read_dir(base.join("gone")).unwrap().count(), 0);

        fs::remove_file(&at).unwrap();
        let folder = PrivateDir::beside(&place, OsStr::new(".new-")).unwrap();
        fs::create_dir(folder.path().join("sub")).unwrap();
        drop(folder);
        assert_eq!(named(".new-"), Vec::<PathBuf>::new());
    }

    /// The real path of what `Place` leads to.
    fn leads_to(path: &Path) -> PathBuf {
        let place = Place::find(path).unwrap();
        fs::canonicalize(place.path().unwrap()).unwrap()
    }

    #[test]
    fn follows_trusted_links_as_the_kernel_does() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/f"), "").unwrap();
        symlink("a/b", root.join("relative")).unwrap();
        symlink(root.join("a"), root.join("absolute")).unwrap();
        symlink("../../relative/../b", root.join("a/b/around")).unwrap();
        for path in ["a/b/f", "relative/f", "absolute/b/f", "absolute/b/around/f"] {
            let path = root.join(path);
            assert_eq!(leads_to(&path), root.join("a/b/f"), "{}", path.display());
        }
        assert_eq!(leads_to(Path::new("/")), Path::new("/"));
        symlink("loop", root.join("loop")).unwrap();
        let error = Place::find(&root.join("loop/f")).err().unwrap();
        assert!(error.to_string().contains("too many symlinks"));
        assert!(Place::find(&root.join("a/b/f/x")).is_err());
        assert!(!Place::find(&root.join("none/f")).unwrap().has_parent());
        let folder = |path: &str| Place::folder(&root.join(path)).unwrap();
        assert_eq!(folder("absolute/b/around"), Some(root.join("a/b")));
        assert_eq!(folder("relative"), Some(root.join("a/b")));
        assert_eq!(folder("none"), None);
    }

    #[test]
    fn a_link_where_anyone_can_move_files_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let open = temp.path().join("open");
        fs::create_dir(&open).unwrap();
        symlink("/etc", open.join("link")).unwrap();
        let mode = |mode| fs::set_permissions(&open, fs::Permissions::from_mode(mode)).unwrap();
        mode(0o777);
        let error = Place::find(&open.join("link/x")).err().unwrap();
        assert!(error.to_string().contains("another user"), "{error}");
        // As in /tmp, where only the owner can.
        mode(0o1777);
        assert!(Place::find(&open.join("link/x")).is_ok());
    }

    #[test]
    fn only_a_file_is_opened() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("f"), "x").unwrap();
        symlink("f", temp.path().join("link")).unwrap();
        nix::unistd::mkfifo(&temp.path().join("pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        let open = |name| Place::find(&temp.path().join(name)).unwrap().open();
        assert!(open("f").is_ok());
        assert!(open("link").is_err() && open("pipe").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn swapping_a_directory_later_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for dir in ["mine", "victim"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        let place = Place::find(&root.join("mine/f")).unwrap();
        fs::rename(root.join("mine"), root.join("moved")).unwrap();
        symlink(root.join("victim"), root.join("mine")).unwrap();
        fs::write(place.path().unwrap(), "x").unwrap();
        assert!(root.join("moved/f").exists());
        assert!(!root.join("victim/f").exists());
    }
}
