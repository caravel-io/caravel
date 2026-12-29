//! The folder with the files of modules and the packages of Caravel, each named after its SHA-256.
//!
//! It can be a mount, which can be gone. So whatever is done here begins with [`Store::open`], which opens the folder,
//! looks for its mark, and works relative to the open folder from then on: nothing can end up in the empty folder
//! beneath. A dead NFS server blocks whoever touches the folder, for good. So nothing here may be done while holding
//! the database, nor by anything that hosts need for joining or reporting.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use aws_lc_rs::digest;
use caravel_protocol::download::sha256_from;
use caravel_protocol::messages::nonce;
use caravel_protocol::module::{HostedModule, Stored};
use caravel_protocol::signed::Version;
use nix::errno::Errno;
use nix::fcntl::{AtFlags, OFlag, openat, renameat};
use nix::sys::stat::{Mode, fstatat};
use nix::sys::statvfs::fstatvfs;
use nix::unistd::{UnlinkatFlags, unlinkat};
use time::OffsetDateTime;

use crate::backup::Pause;
use crate::db::{By, Db, NewRelease, Outcome, Source};
use crate::settings::Settings;

/// Says whose folder this is.
pub const MARK: &str = ".caravel-modules";
/// What is still being written.
const NEW: &str = ".new-";
/// What nobody can still be writing.
const OLD: i64 = 3600;
/// This much of the disk stays free, or a twentieth of a small one.
const ROOM: u64 = 1_000_000_000;

#[derive(Clone)]
pub struct Store {
    folder: PathBuf,
    /// Whether the folder is the usual one, which the server makes itself.
    usual: bool,
    state_dir: PathBuf,
    /// Held while files are put in place or cleaned up, by the server and by commands alike. On the local disk.
    lock: PathBuf,
    /// Limit for a binary, and for everything.
    pub most_each: u64,
    pub most: u64,
}

/// The folder, once it is known to be the right one.
pub struct Open(OwnedFd);

/// A file that is being written. It goes away unless it is kept.
struct New<'a> {
    folder: &'a Open,
    name: String,
    file: File,
}

impl Drop for New<'_> {
    fn drop(&mut self) {
        // Gone already if it was kept.
        let _ = unlinkat(
            &self.folder.0,
            self.name.as_str(),
            UnlinkatFlags::NoRemoveDir,
        );
    }
}

impl Store {
    pub fn new(settings: &Settings) -> Self {
        let modules = &settings.modules;
        Self {
            folder: settings.modules_folder(),
            usual: modules.folder.is_none(),
            state_dir: settings.state_dir.clone(),
            lock: settings.state_dir.join("modules.lock"),
            most_each: modules.file_size,
            most: modules.size,
        }
    }

    /// Make the folder ready, and put the mark in it. Changes nothing if that was done.
    pub fn prepare(&self, db: &Db) -> Result<()> {
        let folder = self.folder.display();
        if self.usual && !self.folder.exists() {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&self.folder)
                .with_context(|| format!("creating {folder}"))?;
        }
        let meta = fs::metadata(&self.folder).with_context(|| {
            format!(
                "looking at {folder}, which must be a folder that the user of the server can use"
            )
        })?;
        if !meta.is_dir() || meta.mode() & 0o002 != 0 {
            bail!("{folder} must be a folder that not every user can write to");
        }
        let id = db.store_id()?;
        let mark = self.folder.join(MARK);
        match (fs::read_to_string(&mark), id) {
            (Ok(found), Some(id)) if found.trim() == id => Ok(()),
            (Ok(_), _) => bail!(
                "{folder} belongs to another caravel-server, as its file {MARK} says; two servers cannot \
                 share a folder"
            ),
            (Err(e), _) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("reading {}", mark.display()))
            }
            (Err(_), id) => {
                if !db.module_files()?.is_empty() {
                    bail!(
                        "the server has modules, and {folder} is not the folder they are in; copy \
                         everything from there, with the file {MARK}"
                    );
                }
                let id = match id {
                    Some(id) => id,
                    None => nonce()?,
                };
                let write = || -> Result<()> {
                    let mut file = (File::options().write(true).create_new(true))
                        .mode(0o600)
                        .open(&mark)?;
                    file.write_all(format!("{id}\n").as_bytes())?;
                    Ok(file.sync_all()?)
                };
                write().with_context(|| {
                    format!("writing {}, as the user of the server", mark.display())
                })?;
                db.set_store_id(&id)
            }
        }
    }

    /// The folder, if it is there and the right one.
    pub fn open(&self, db: &Db) -> Result<Open> {
        let folder = self.folder.display();
        let id = db.store_id()?;
        let id = id.with_context(|| {
            format!("{folder} is not ready for modules; `caravel-server modules init` does that")
        })?;
        let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
        let open = nix::fcntl::open(&self.folder, flags, Mode::empty());
        let open = Open(open.with_context(|| format!("opening {folder}"))?);
        let mut found = String::new();
        match open.file(MARK) {
            Ok(file) => file.take(100).read_to_string(&mut found).map(drop)?,
            Err(e) if e.downcast_ref() == Some(&Errno::ENOENT) => bail!(
                "{folder} is not the folder for modules that was set up, as it has no file {MARK}; if it is \
                 a mount, it is not there"
            ),
            Err(e) => return Err(e).with_context(|| format!("reading {MARK} in {folder}")),
        }
        if found.trim() != id {
            bail!("{folder} belongs to another caravel-server, as its file {MARK} says");
        }
        Ok(open)
    }

    /// Wait until nobody else puts files in place or cleans up.
    fn alone(&self) -> Result<File> {
        let context = || format!("locking {}", self.lock.display());
        let file = File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&self.lock)
            .with_context(context)?;
        for _ in 0..300 {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(fs::TryLockError::Error(e)) => return Err(e).with_context(context),
            }
        }
        bail!("something else has been working on the modules for 30 seconds; try again later")
    }

    /// Whether this version could be added now, by its sizes and hashes.
    pub fn may_add(&self, db: &Db, new: &HostedModule) -> Result<Outcome> {
        if let Err(e) = new.check(self.most_each) {
            return Ok(Outcome::No(400, format!("{e:#}")));
        }
        let outcome = db.may_publish(new, self.most)?;
        if outcome == Outcome::New && !self.open(db)?.has_room(new.size())? {
            let why = "the disk with the modules of the server is nearly full";
            return Ok(Outcome::No(507, why.into()));
        }
        Ok(outcome)
    }

    /// Add a version. `from` gives its files one after the other, as in [`HostedModule::files`]. Nothing of them
    /// is looked at but size and hash.
    pub fn add(
        &self,
        db: &Db,
        by: &By,
        new: &HostedModule,
        source: Option<&Source>,
        from: &mut dyn Read,
    ) -> Result<Outcome> {
        match self.may_add(db, new)? {
            Outcome::New => {}
            other => return Ok(other),
        }
        let files = new
            .files()
            .map(|(system, stored)| (system.unwrap_or("code"), stored));
        self.place(db, files, from, || db.publish(by, new, source, self.most))
    }

    /// Add packages of a version of Caravel, whose signature was checked. `from` gives them one after the other.
    pub fn add_release(
        &self,
        db: &Db,
        by: &By,
        new: &NewRelease,
        from: &mut dyn Read,
    ) -> Result<Outcome> {
        match db.may_add_release(new, self.most)? {
            Outcome::New => {}
            other => return Ok(other),
        }
        let size = new.packages.iter().map(|package| package.file.size).sum();
        if !self.open(db)?.has_room(size)? {
            return Ok(Outcome::No(
                507,
                "the disk with the modules of the server is nearly full".into(),
            ));
        }
        let files = new
            .packages
            .iter()
            .map(|package| (package.name.as_str(), &package.file));
        self.place(db, files, from, || db.add_release(by, new, self.most))
    }

    /// Receive files one after the other, and put them in place once all are as announced. Then `commit` adds them to the
    /// database, while nobody cleans up.
    fn place<'a>(
        &self,
        db: &Db,
        wanted: impl Iterator<Item = (&'a str, &'a Stored)>,
        from: &mut dyn Read,
        commit: impl FnOnce() -> Result<Outcome>,
    ) -> Result<Outcome> {
        let folder = self.open(db)?;
        let mut files = vec![];
        for (what, stored) in wanted {
            match folder.receive(stored, from)? {
                Ok(file) => files.push((file, stored)),
                Err(why) => return Ok(Outcome::No(400, format!("{what}: {why}"))),
            }
        }
        if !matches!(from.read(&mut [0]), Ok(0)) {
            return Ok(Outcome::No(400, "there is more than was announced".into()));
        }
        let _alone = self.alone()?;
        for (file, stored) in &files {
            // Also if there is one, which may be damaged.
            renameat(
                &folder.0,
                file.name.as_str(),
                &folder.0,
                stored.sha256.as_str(),
            )
            .context("putting a file in its place")?;
        }
        folder.sync()?;
        commit()
    }

    /// Open a file for reading.
    pub fn read(&self, db: &Db, stored: &Stored) -> Result<File> {
        let file = self.open(db)?.file(&stored.sha256);
        let file = file.with_context(|| {
            let folder = self.folder.display();
            format!("opening {} in {folder}", stored.sha256)
        })?;
        if file.metadata()?.len() != stored.size {
            bail!(
                "{} is damaged: it has another size than it should",
                stored.sha256
            );
        }
        Ok(file)
    }

    /// Remove a version, and the files that no other one has.
    pub fn remove(&self, db: &Db, by: &By, name: &str, tag: &str) -> Result<bool> {
        // First, so that nothing is removed if its files cannot be.
        let folder = self.open(db)?;
        let _alone = self.alone()?;
        let removed = db.remove_module(by, name, tag)?;
        self.delete_unused(db, &folder, false)?;
        Ok(removed)
    }

    /// Remove a version of Caravel. Hosts that have it keep it.
    pub fn remove_release(&self, db: &Db, by: &By, version: Version) -> Result<bool> {
        let folder = self.open(db)?;
        let _alone = self.alone()?;
        let removed = db.remove_release(by, version)?;
        self.delete_unused(db, &folder, false)?;
        Ok(removed)
    }

    /// Delete what a crash left. Also finds out whether the folder is there.
    pub fn clean(&self, db: &Db) -> Result<()> {
        let folder = self.open(db)?;
        let _alone = self.alone()?;
        self.delete_unused(db, &folder, true)
    }

    /// While a backup is being made, this is left to the next time that the server cleans up.
    fn delete_unused(&self, db: &Db, folder: &Open, all: bool) -> Result<()> {
        match Pause::none(&self.state_dir)? {
            Some(_no_backup) => folder.clean(&db.module_files()?, all),
            None => Ok(()),
        }
    }

    /// The versions whose files are missing or damaged, with what is wrong.
    pub fn verify(&self, db: &Db) -> Result<Vec<String>> {
        let mut wrong = vec![];
        for package in db
            .releases()?
            .into_iter()
            .flat_map(|release| release.packages)
        {
            match self.read(db, &package.file).and_then(sha256_from) {
                Ok(sha256) if sha256 == package.file.sha256 => {}
                Ok(_) => wrong.push(format!("{}: it is damaged", package.name)),
                Err(e) => wrong.push(format!("{}: {e:#}", package.name)),
            }
        }
        for kept in db.modules(None)? {
            for (system, stored) in kept.module.files().filter(|_| kept.removed_at.is_none()) {
                let what = system.unwrap_or("code");
                let found = self.read(db, stored).and_then(sha256_from);
                match found {
                    Ok(sha256) if sha256 == stored.sha256 => {}
                    Ok(_) => wrong.push(format!("{}, {what}: it is damaged", kept.module)),
                    Err(e) => wrong.push(format!("{}, {what}: {e:#}", kept.module)),
                }
            }
        }
        Ok(wrong)
    }

    pub fn path(&self) -> &Path {
        &self.folder
    }
}

/// Whether so much fits, and leaves some of the disk free.
pub fn has_room(folder: impl AsFd, size: u64) -> Result<bool> {
    let disk = fstatvfs(folder).context("asking how much space is left")?;
    // Their types differ between systems.
    #[allow(clippy::useless_conversion)]
    let (free, all, block) = (
        u64::from(disk.blocks_available()),
        u64::from(disk.blocks()),
        u64::from(disk.fragment_size()),
    );
    let (free, all) = (free.saturating_mul(block), all.saturating_mul(block));
    Ok(free.saturating_sub(size) > ROOM.min(all / 20))
}

impl Open {
    /// A plain file in the folder, and never what a link leads to.
    pub fn file(&self, name: &str) -> Result<File> {
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        let file = File::from(openat(&self.0, name, flags, Mode::empty())?);
        if !file.metadata()?.is_file() {
            bail!("{name} is not a file");
        }
        Ok(file)
    }

    fn sync(&self) -> Result<()> {
        nix::unistd::fsync(&self.0).context("writing the folder with the modules")
    }

    fn has_room(&self, size: u64) -> Result<bool> {
        has_room(&self.0, size)
    }

    /// Write one file, and say what is wrong with it if its size or hash is not what was announced.
    fn receive(&self, stored: &Stored, from: &mut dyn Read) -> Result<Result<New<'_>, String>> {
        let name = format!("{NEW}{}", nonce()?);
        let flags = OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC;
        let file = openat(
            &self.0,
            name.as_str(),
            flags,
            Mode::from_bits_truncate(0o600),
        );
        let file = file.context(
            "writing to the folder with the modules; the systemd service may only write to another one than the \
             usual with `ReadWritePaths`",
        )?;
        let mut new = New {
            folder: self,
            name,
            file: file.into(),
        };
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut left = stored.size;
        let mut buffer = vec![0; 64 * 1024];
        while left > 0 {
            let part = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let n = match from.read(&mut buffer[..part]) {
                Ok(0) | Err(_) => return Ok(Err("it ended early".into())),
                Ok(n) => n,
            };
            hash.update(&buffer[..n]);
            new.file
                .write_all(&buffer[..n])
                .context("writing to the folder with the modules")?;
            left -= n as u64;
        }
        if hex::encode(hash.finish()) != stored.sha256 {
            return Ok(Err("it has another SHA-256 than was announced".into()));
        }
        new.file
            .sync_all()
            .context("writing to the folder with the modules")?;
        Ok(Ok(new))
    }

    /// Delete the files that no version has, and with `all`, those that somebody stopped writing long ago.
    fn clean(&self, wanted: &HashSet<String>, all: bool) -> Result<()> {
        let context = "listing the folder with the modules";
        let copy = self.0.try_clone().context(context)?;
        let mut names = vec![];
        for entry in nix::dir::Dir::from_fd(copy).context(context)?.iter() {
            names.push(
                entry
                    .context(context)?
                    .file_name()
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        let long_ago = OffsetDateTime::now_utc().unix_timestamp() - OLD;
        for name in names {
            let is_file = name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit());
            let is_old = || {
                let meta = fstatat(&self.0, name.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW);
                meta.is_ok_and(|meta| meta.st_mtime < long_ago)
            };
            // Nothing that is not from here.
            let over =
                is_file && !wanted.contains(&name) || all && name.starts_with(NEW) && is_old();
            if over {
                unlinkat(&self.0, name.as_str(), UnlinkatFlags::NoRemoveDir)
                    .with_context(|| format!("deleting {name}"))?;
            }
        }
        Ok(())
    }
}
