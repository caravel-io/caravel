//! `caravel-server backup`: everything that the server needs to be set up again, while it goes on working.
//!
//! The database is copied in one read, which keeps nobody from writing to it. The other files never change once they are there,
//! or are replaced as a whole. Those of modules are not deleted meanwhile: see [`Pause`].

use std::fs::{self, File};
use std::io::{BufWriter, IsTerminal as _, Read, Write};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::{complain, output, say};
use flate2::{Compression, write::GzEncoder};
use nix::unistd::{Gid, Group, Uid, User};
use tar::{EntryType, Header};

use crate::db::{By, Db};
use crate::modules::store::{Store, has_room};
use crate::settings::Settings;
use crate::text::bytes;

/// The copy of the database, beside it until it is in the backup.
const COPY: &str = "backup.db";

/// While someone holds this, no files of modules are deleted. A backup has it alone, and whoever deletes shares it.
pub struct Pause(#[allow(dead_code)] File);

impl Pause {
    fn file(state_dir: &Path) -> Result<File> {
        let path = state_dir.join("backup.lock");
        let file = File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path);
        file.with_context(|| format!("locking {}", path.display()))
    }

    /// For a backup.
    fn begin(state_dir: &Path) -> Result<Self> {
        let file = Self::file(state_dir)?;
        // Deleting takes a moment, and another backup much longer.
        for _ in 0..50 {
            match file.try_lock() {
                Ok(()) => return Ok(Self(file)),
                Err(fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(fs::TryLockError::Error(e)) => return Err(e).context("locking"),
            }
        }
        bail!("another backup is being made; try again when it is done")
    }

    /// For deleting files. `None` while a backup is being made.
    pub fn none(state_dir: &Path) -> Result<Option<Self>> {
        let file = Self::file(state_dir)?;
        match file.try_lock_shared() {
            Ok(()) => Ok(Some(Self(file))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e).context("locking"),
        }
    }
}

/// Write the backup to a file, which is only there once it is complete.
///
/// Root may write where the user of the server may not. So this stays root and touches nothing but that file, and
/// another process, which gives up root, reads the data.
pub fn to_file(config: &Path, file: &Path, no_modules: bool) -> Result<()> {
    if file.is_dir() {
        bail!(
            "{} is a folder; give the name of a file in it",
            file.display()
        );
    }
    let folder = file.parent().filter(|p| !p.as_os_str().is_empty());
    let folder = folder.unwrap_or(Path::new("."));
    // Only its owner can read it.
    let new = tempfile::Builder::new()
        .prefix(".caravel-server-backup-")
        .tempfile_in(folder)
        .with_context(|| format!("writing to {}", folder.display()))?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--config").arg(config).args(["backup", "-"]);
    if no_modules {
        command.arg("--no-modules");
    }
    command
        .stdin(Stdio::null())
        .stdout(new.as_file().try_clone()?);
    if !command
        .status()
        .context("running caravel-server")?
        .success()
    {
        bail!("{} was not written", file.display());
    }
    new.as_file().sync_all()?;
    let size = new.as_file().metadata()?.len();
    let writing = || format!("writing {}", file.display());
    new.persist(file).with_context(writing)?;
    say!("saved {}, {}", file.display(), bytes(size));
    Ok(())
}

/// Write the backup to standard output, as the user of the server.
pub fn to_stdout(settings: &Settings, config: &Path, by: &By, no_modules: bool) -> Result<()> {
    let out = std::io::stdout().lock();
    if out.is_terminal() {
        bail!("this would print the backup to the terminal; give a file, or use `> FILE`");
    }
    let dir = &settings.state_dir;
    let db = Db::open(&settings.database(), false)?;
    let _pause = Pause::begin(dir)?;
    // First, so that it is in there.
    db.noted(by, "make backup", "", || Ok(()))?;
    let store = Store::new(settings);
    // Before the work, as this says when a mount is not there.
    let folder =
        match !no_modules && db.store_id()?.is_some() {
            true => Some(store.open(&db).context(
                "the modules cannot be read; `--no-modules` makes a backup without them",
            )?),
            false => None,
        };
    let copy = Copy::of(&db, settings)?;

    let gzip = GzEncoder::new(BufWriter::new(out), Compression::default());
    let mut archive = Archive(tar::Builder::new(gzip));
    let config = std::path::absolute(config)?;
    archive.file(&config, &config)?;
    archive.folder(dir)?;
    let mut names = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // Locks, what is still being written, and the database with its other files.
        let is_left_out = name.starts_with('.')
            || name.ends_with(".lock")
            || name.starts_with("server.db")
            || name == COPY;
        if entry.file_type()?.is_file() && !is_left_out {
            names.push(name);
        }
    }
    names.sort();
    for name in names {
        let path = dir.join(name);
        archive.file(&path, &path)?;
    }
    archive.file(&copy.path, &settings.database())?;
    if let Some(folder) = &folder {
        archive.folder(store.path())?;
        for name in std::iter::once(crate::modules::store::MARK)
            .chain(copy.modules.iter().map(String::as_str))
        {
            match folder.file(name) {
                Ok(file) => archive.add(file, &store.path().join(name))?,
                // Lost before, and no reason to be without a backup of the rest.
                Err(e) => complain!(
                    "{} a file of a module is missing in the backup, {name}: {e:#}; `caravel-server modules \
                     verify` says which",
                    output::warning()
                ),
            }
        }
    }
    let mut out = archive.0.into_inner()?.finish()?;
    out.flush().context("writing the backup")
}

/// A copy of the database as it was at one moment. It goes away afterwards.
struct Copy {
    path: PathBuf,
    /// The names of the files that its modules need.
    modules: Vec<String>,
}

impl Copy {
    fn of(db: &Db, settings: &Settings) -> Result<Self> {
        let (dir, path) = (&settings.state_dir, settings.state_dir.join(COPY));
        // That of a backup that was killed.
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("deleting {}", path.display()));
            }
            _ => {}
        }
        // With what is not in the main file yet.
        let database = settings.database();
        let size = |path: &Path| fs::metadata(path).map_or(0, |meta| meta.len());
        let size = size(&database) + size(&database.with_extension("db-wal"));
        if !has_room(File::open(dir)?, size)? {
            bail!(
                "{} needs {} more for a copy of the database",
                dir.display(),
                bytes(size)
            );
        }
        let mut copy = Self {
            path,
            modules: vec![],
        };
        output::create_file(&copy.path, b"", 0o600)?;
        copy.modules = db.copy(&copy.path)?.into_iter().collect();
        copy.modules.sort();
        Ok(copy)
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A tar file, in which everything has its whole path, without the first `/`.
struct Archive<W: Write>(tar::Builder<W>);

impl<W: Write> Archive<W> {
    fn file(&mut self, from: &Path, path: &Path) -> Result<()> {
        let file = File::open(from).with_context(|| format!("opening {}", from.display()))?;
        self.add(file, path)
    }

    fn add(&mut self, file: File, path: &Path) -> Result<()> {
        let mut header = header(&file.metadata()?)?;
        let size = header.size()?;
        self.0
            .append_data(&mut header, inside(path), file.take(size))
            .with_context(|| format!("adding {} to the backup", path.display()))
    }

    fn folder(&mut self, path: &Path) -> Result<()> {
        let meta = fs::metadata(path).with_context(|| format!("looking at {}", path.display()))?;
        let mut header = header(&meta)?;
        header.set_entry_type(EntryType::Directory);
        header.set_size(0);
        self.0
            .append_data(&mut header, inside(path), std::io::empty())
            .with_context(|| format!("adding {} to the backup", path.display()))
    }
}

fn inside(path: &Path) -> &Path {
    path.strip_prefix("/").unwrap_or(path)
}

/// With the names of its owners, as their numbers differ on another machine.
fn header(meta: &fs::Metadata) -> Result<Header> {
    let mut header = Header::new_gnu();
    header.set_size(meta.len());
    header.set_mode(meta.mode() & 0o777);
    header.set_mtime(meta.mtime().unsigned_abs());
    header.set_uid(meta.uid().into());
    header.set_gid(meta.gid().into());
    if let Ok(Some(user)) = User::from_uid(Uid::from_raw(meta.uid())) {
        header.set_username(&user.name)?;
    }
    if let Ok(Some(group)) = Group::from_gid(Gid::from_raw(meta.gid())) {
        header.set_groupname(&group.name)?;
    }
    Ok(header)
}
