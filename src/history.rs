//! The old content of files that Caravel replaced or deleted, so that it can be put back.
//!
//! It is in `history/` in the state folder: each content once, in a file named after its SHA-256, and
//! `index.jsonl`, with a line for each time that something was kept. Nothing in it is ever sent
//! anywhere, and only the user who runs Caravel can read it. So files that hold a secret are kept too.
//!
//! Keeping is a safety net, so it never fails a run.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use nix::sys::statvfs::statvfs;
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::output;
use crate::place::Place;
use crate::resource::common::sha256_hex;
use crate::resource::download::sha256_from;
use crate::state::{self, read_map, write_map};

/// What an entry costs besides its content: a block on disk for a small file, and its line.
const OVERHEAD: u64 = 4096;

/// With less room than this on the disk, and less than a twentieth of it, nothing more is kept.
const ROOM: u64 = 1_000_000_000;

/// How long to keep things, and how much.
#[derive(Clone, Copy)]
pub struct Limits {
    pub age: Duration,
    /// In bytes. Nothing is kept if this is 0.
    pub size: u64,
}

impl Limits {
    /// The largest file to keep, so that one cannot push out everything else.
    pub fn file(self) -> u64 {
        self.size / 10
    }
}

/// Read a size such as `100MB`, or `0`.
pub fn size(text: &str) -> Result<u64> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "" if digits == "0" => 1,
        "kB" | "KB" => 1000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        _ => 0,
    };
    let bytes = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
    match bytes.filter(|_| unit > 0) {
        Some(bytes) => Ok(bytes),
        None => bail!("{text:?} is not a size; write it as 500kB, 100MB or 1GB, or 0 for none"),
    }
}

/// What was done to a file when its old content was kept.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Replaced,
    Deleted,
    /// By `caravel history restore`.
    Restored,
}

/// A file as it was.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Kept {
    /// When it was replaced or deleted.
    #[serde(with = "time::serde::rfc3339")]
    pub time: OffsetDateTime,
    /// Without symlinks among its directories.
    pub path: PathBuf,
    /// Of its content, as in the report of the run. `None` if the file was too large to keep.
    pub sha256: Option<String>,
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    /// Octal, such as `0644`.
    pub mode: String,
    pub how: How,
    /// The `run_id` in the report of that run.
    pub run: Option<String>,
    /// The manifest of that run.
    pub manifest: Option<PathBuf>,
    /// Where the resource that did it was declared, as in the output of that run.
    pub declared: Option<String>,
}

impl Kept {
    fn cost(&self) -> u64 {
        self.sha256.as_ref().map_or(0, |_| self.size) + OVERHEAD
    }

    /// The same for the same version of the same file, kept at another time.
    fn version(&self) -> (Option<&str>, &Path, u32, u32, &str) {
        let sha256 = self.sha256.as_deref();
        (sha256, &self.path, self.uid, self.gid, &self.mode)
    }
}

/// The index, as it is on disk.
#[derive(Default)]
struct Index {
    /// Oldest first.
    kept: Vec<Kept>,
    /// Whether it is worth writing again: a line is damaged, or many are out of date.
    untidy: bool,
}

impl Index {
    fn read(dir: &Path) -> Result<Self> {
        let path = index_path(dir);
        let text = match fs::read(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let mut index = Self {
            // A line that a power cut left without its end would spoil the next one.
            untidy: !text.is_empty() && !text.ends_with(b"\n"),
            ..Self::default()
        };
        let mut all: Vec<Kept> = vec![];
        for line in text.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            match serde_json::from_slice(line) {
                Ok(kept) => all.push(kept),
                Err(_) => index.untidy = true,
            }
        }
        // Of the same version of a file, only the last.
        let numbered = all.iter().enumerate();
        let last: HashMap<_, usize> = numbered.map(|(i, k)| (k.version(), i)).collect();
        let last: HashSet<usize> = last.into_values().collect();
        index.untidy |= all.len() > 2 * last.len() + 100;
        let numbered = all.into_iter().enumerate();
        index.kept = numbered
            .filter_map(|(i, kept)| last.contains(&i).then_some(kept))
            .collect();
        Ok(index)
    }

    fn write(&self, dir: &Path) -> Result<()> {
        let mut text = vec![];
        for line in &self.kept {
            serde_json::to_writer(&mut text, line)?;
            text.push(b'\n');
        }
        output::write_file(&index_path(dir), &text, 0o600)
    }
}

fn folder(state: &Path) -> PathBuf {
    state::file(state, "history")
}

fn index_path(dir: &Path) -> PathBuf {
    dir.join("index.jsonl")
}

/// What is kept, oldest first.
pub fn read(state: &Path, limits: Limits) -> Result<Vec<Kept>> {
    let mut kept = Index::read(&folder(state))?.kept;
    let oldest = OffsetDateTime::now_utc() - limits.age;
    kept.retain(|k| k.time >= oldest);
    Ok(kept)
}

/// The content of something that was kept.
pub fn content(state: &Path, sha256: &str) -> Result<Vec<u8>> {
    let path = folder(state).join(sha256);
    let content = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    if sha256_hex(&content) != sha256 {
        bail!("{} is damaged", path.display());
    }
    Ok(content)
}

/// Files whose content a manifest decides, with where each is declared, by manifest. One that ends in
/// `/` is about everything in a folder.
type Managed = BTreeMap<PathBuf, BTreeMap<String, String>>;

const MANAGED: &str = "managed.json";

/// The manifest that managed `path` when it was last applied, and where that is declared.
pub fn manager(state: &Path, path: &Path) -> Result<Option<(PathBuf, String)>> {
    let managed: Managed = read_map(&state::file(state, MANAGED))?;
    let folders = path.ancestors().skip(1).map(within);
    let names: Vec<String> = std::iter::once(path.display().to_string())
        .chain(folders)
        .collect();
    for (manifest, files) in managed.into_iter().filter(|(m, _)| m.exists()) {
        if let Some(at) = names.iter().find_map(|name| files.get(name)) {
            return Ok(Some((manifest, at.clone())));
        }
    }
    Ok(None)
}

fn within(dir: &Path) -> String {
    format!("{}/", dir.display())
}

/// Keeps what one run replaces.
pub struct History(Option<RefCell<Keeper>>);

struct Keeper {
    state: PathBuf,
    limits: Limits,
    index: Index,
    /// The run and its manifest, if this is one.
    run: Option<(String, PathBuf)>,
    /// Where what is being applied now was declared.
    declared: String,
    /// What this run may still add: of files of other users, and of the rest. More would only push out
    /// what it kept before.
    left: [u64; 2],
    /// Something could not be written, so this run keeps nothing more.
    failed: bool,
    managed: BTreeMap<String, String>,
}

impl History {
    /// Keep nothing, as when nothing may change.
    pub fn off() -> Rc<Self> {
        Rc::new(Self(None))
    }

    /// For the run with this id and manifest, or for a restore. Only one may use it at a time, so
    /// have the [lock](state::Lock).
    pub fn open(state: &Path, limits: Limits, run: Option<(String, PathBuf)>) -> Rc<Self> {
        let index = Index::read(&folder(state));
        let mut keeper = Keeper {
            state: state.into(),
            limits,
            index: Index::default(),
            run,
            declared: String::new(),
            left: [limits.size; 2],
            failed: false,
            managed: BTreeMap::new(),
        };
        match index {
            Ok(index) => keeper.index = index,
            Err(e) => keeper.done(Err(e)),
        }
        if keeper.index.untidy || keeper.has_expired() || keeper.is_full() {
            let tidied = keeper.tidy();
            keeper.done(tidied);
        }
        Rc::new(Self(Some(RefCell::new(keeper))))
    }

    fn with(&self, act: impl FnOnce(&mut Keeper)) {
        if let Some(keeper) = &self.0 {
            act(&mut keeper.borrow_mut());
        }
    }

    /// Note where what is applied from now on is declared.
    pub fn declaring(&self, at: impl FnOnce() -> String) {
        self.with(|keeper| keeper.declared = at());
    }

    /// Note that the manifest decides the content of `place`, or of what is in it.
    pub fn manages(&self, place: &Place, inside: bool) {
        self.with(|keeper| {
            let path = place.real();
            let name = if inside {
                within(&path)
            } else {
                path.display().to_string()
            };
            keeper.managed.insert(name, keeper.declared.clone());
        });
    }

    /// Keep the file at `place` as it is now, or all files in it if it is a directory. Anything else is
    /// skipped.
    pub fn keep(&self, place: &Place, how: How) {
        self.with(|keeper| keeper.keep(place, how));
    }

    /// Remember what the manifest manages. `whole` is whether the run got to its end.
    pub fn finish(&self, whole: bool) {
        self.with(|keeper| {
            if let Err(e) = keeper.write_managed(whole) {
                complain!("{} {e:#}", output::warning());
            }
        });
    }
}

impl Keeper {
    /// Warn if something could not be written, and leave it at that for this run: there would be one
    /// warning for each file.
    fn done(&mut self, result: Result<()>) {
        if let (Err(e), false) = (result, self.failed) {
            self.failed = true;
            let warning = output::warning();
            complain!("{warning} this run keeps no old versions of files: {e:#}");
        }
    }

    fn has_expired(&self) -> bool {
        let oldest = OffsetDateTime::now_utc() - self.limits.age;
        self.index.kept.iter().any(|k| k.time < oldest)
    }

    fn size(&self) -> u64 {
        self.index.kept.iter().map(Kept::cost).sum()
    }

    fn is_full(&self) -> bool {
        self.size() > self.limits.size
    }

    fn append(&self, line: &Kept) -> Result<()> {
        let dir = self.make_folder()?;
        let path = index_path(&dir);
        let mut text = serde_json::to_vec(line)?;
        text.push(b'\n');
        let mut options = fs::OpenOptions::new();
        let file = options.create(true).append(true).mode(0o600).open(&path);
        file.and_then(|mut file| {
            file.write_all(&text)?;
            file.sync_data()
        })
        .with_context(|| format!("writing {}", path.display()))
    }

    fn make_folder(&self) -> Result<PathBuf> {
        let dir = folder(&self.state);
        if !dir.exists() {
            let mut builder = fs::DirBuilder::new();
            (builder.recursive(true).mode(0o700).create(&dir))
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        Ok(dir)
    }

    fn keep(&mut self, place: &Place, how: How) {
        if self.failed || self.limits.size == 0 {
            return;
        }
        let (Ok(at), Ok(Some(meta))) = (place.path(), place.lstat()) else {
            return;
        };
        if meta.is_file() {
            self.keep_file(&at, &place.real(), how);
        } else if meta.is_dir()
            && let Ok(entries) = fs::read_dir(at)
        {
            for entry in entries.flatten() {
                // By a safe walk each time, as the folder may belong to another user.
                if let Ok(place) = Place::find(&place.real().join(entry.file_name())) {
                    self.keep(&place, how);
                }
            }
        }
    }

    /// `at` is the path to work with, and `real` the one to note.
    fn keep_file(&mut self, at: &Path, real: &Path, how: How) {
        let others = fs::symlink_metadata(at).is_ok_and(|m| !is_own(m.uid()));
        let left = usize::from(!others);
        if self.failed || self.left[left] == 0 {
            return;
        }
        if real.to_str().is_none() {
            let (warning, path) = (output::warning(), real.display());
            return complain!(
                "{warning} the old version of {path} is not kept, as its name is not UTF-8"
            );
        }
        let found = match self.is_nearly_full() {
            Ok(false) => self.store(at),
            Ok(true) => {
                let e = anyhow!("the disk with {} is nearly full", self.state.display());
                return self.done(Err(e));
            }
            Err(e) => Err(e),
        };
        let (meta, sha256) = match found {
            Ok(Some(found)) => found,
            // It went away, or became something else.
            Ok(None) => return,
            Err(e) => return self.done(Err(e)),
        };
        let run = self.run.clone();
        let kept = Kept {
            time: OffsetDateTime::now_utc(),
            path: real.into(),
            sha256,
            size: meta.len(),
            uid: meta.uid(),
            gid: meta.gid(),
            mode: format!("{:04o}", meta.mode() & 0o7777),
            how,
            declared: run.is_some().then(|| self.declared.clone()),
            manifest: run.as_ref().map(|(_, manifest)| manifest.clone()),
            run: run.map(|(id, _)| id),
        };
        let left = &mut self.left[left];
        if *left < kept.cost() {
            let (warning, path) = (output::warning(), real.display());
            complain!(
                "{warning} the old version of {path} is not kept, nor that of others after it: \
                 this run replaces or deletes more than the `size` of the history"
            );
            *left = 0;
            // What was stored just now.
            let made = self.tidy();
            return self.done(made);
        }
        *left -= kept.cost();
        let made = self.add(kept);
        self.done(made);
    }

    /// Too little room to use any of it for this: a full disk stops services.
    fn is_nearly_full(&self) -> Result<bool> {
        let dir = self.make_folder()?;
        let disk = statvfs(&dir).with_context(|| format!("looking at {}", dir.display()))?;
        // Their types differ between systems.
        #[allow(clippy::useless_conversion)]
        let (free, all) = (u64::from(disk.blocks_available()), u64::from(disk.blocks()));
        #[allow(clippy::useless_conversion)]
        let block = u64::from(disk.fragment_size());
        Ok(free.saturating_mul(block) < ROOM.min(all.saturating_mul(block) / 20))
    }

    /// Copy the content of the file at `at`, and say what it was, without its hash if it is too large to keep.
    /// `None` if it is not a file.
    fn store(&self, at: &Path) -> Result<Option<(fs::Metadata, Option<String>)>> {
        let Some((meta, file)) =
            open_file(at).with_context(|| format!("reading {}", at.display()))?
        else {
            return Ok(None);
        };
        let most = self.limits.file();
        if meta.len() > most {
            return Ok(Some((meta, None)));
        }
        let dir = self.make_folder()?;
        let mut copy = tempfile::NamedTempFile::new_in(&dir)?;
        let size = io::copy(&mut file.take(most + 1), &mut copy)
            .with_context(|| format!("copying {} to {}", at.display(), dir.display()))?;
        // It grew just now.
        if size > most {
            return Ok(Some((meta, None)));
        }
        copy.as_file().sync_all()?;
        let sha256 = sha256_from(copy.reopen()?)?;
        copy.persist(dir.join(&sha256))?;
        Ok(Some((meta, Some(sha256))))
    }

    /// Note something whose content is stored.
    fn add(&mut self, kept: Kept) -> Result<()> {
        self.append(&kept)?;
        self.index.kept.retain(|k| k.version() != kept.version());
        self.index.kept.push(kept);
        match self.is_full() {
            true => self.tidy(),
            false => Ok(()),
        }
    }

    /// Drop what is too old, and what does not fit.
    ///
    /// When it is full, files of other users go first. Whoever can fill a folder that a manifest
    /// purges could otherwise push out everything else.
    fn tidy(&mut self) -> Result<()> {
        let dir = folder(&self.state);
        let oldest = OffsetDateTime::now_utc() - self.limits.age;
        let index = &mut self.index;
        index.kept.retain(|k| k.time >= oldest);
        let mut size: u64 = index.kept.iter().map(Kept::cost).sum();
        if size > self.limits.size {
            let mut order: Vec<usize> = (0..index.kept.len()).collect();
            order.sort_by_key(|i| is_mine(&index.kept[*i]));
            let mut gone = HashSet::new();
            for i in order {
                // Some room, or the next file would have it do this again.
                if size <= self.limits.size / 10 * 9 {
                    break;
                }
                size -= index.kept[i].cost();
                gone.insert(i);
            }
            let mut at = 0..;
            index
                .kept
                .retain(|_| at.next().is_none_or(|i| !gone.contains(&i)));
        }
        index.write(&dir)?;
        index.untidy = false;
        let used: HashSet<&str> = (index.kept.iter())
            .filter_map(|k| k.sha256.as_deref())
            .collect();
        for entry in fs::read_dir(&dir)?.flatten() {
            let name = entry.file_name();
            let is_content = name.len() == 64;
            if is_content && !name.to_str().is_some_and(|name| used.contains(name)) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn write_managed(&mut self, whole: bool) -> Result<()> {
        let Some((_, manifest)) = &self.run else {
            return Ok(());
        };
        let path = state::file(&self.state, MANAGED);
        let before: Managed = read_map(&path)?;
        let mut now = before.clone();
        let mut mine = std::mem::take(&mut self.managed);
        // The rest of it was not reached.
        if !whole && let Some(before) = now.remove(manifest) {
            for (name, at) in before {
                mine.entry(name).or_insert(at);
            }
        }
        now.insert(manifest.clone(), mine);
        now.retain(|manifest, files| !files.is_empty() && manifest.exists());
        if now != before {
            write_map(&path, &now)?;
        }
        Ok(())
    }
}

/// Whether a file belonged to root, or to the user running Caravel.
fn is_mine(kept: &Kept) -> bool {
    is_own(kept.uid)
}

fn is_own(uid: u32) -> bool {
    [0, Uid::effective().as_raw()].contains(&uid)
}

/// Open a file. `None` if there is none, or something else.
fn open_file(at: &Path) -> io::Result<Option<(fs::Metadata, fs::File)>> {
    // Another user could have swapped it for a link to a private file, or for a pipe.
    let flags = nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK;
    let mut options = fs::OpenOptions::new();
    let file = match options.read(true).custom_flags(flags).open(at) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    Ok(meta.is_file().then_some((meta, file)))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Machine {
        dir: tempfile::TempDir,
        limits: Limits,
    }

    impl Machine {
        fn new(size: u64) -> Self {
            output::silence();
            let age = Duration::from_secs(86400);
            let machine = Self {
                dir: tempfile::tempdir().unwrap(),
                limits: Limits { age, size },
            };
            fs::create_dir(machine.path("files")).unwrap();
            machine
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().canonicalize().unwrap().join(name)
        }

        fn state(&self) -> PathBuf {
            self.path("var")
        }

        fn run(&self) -> Rc<History> {
            let run = Some(("id".into(), self.path("init.cvl")));
            History::open(&self.state(), self.limits, run)
        }

        fn place(&self, name: &str) -> Place {
            Place::find(&self.path(&format!("files/{name}"))).unwrap()
        }

        /// Write a file, and keep it.
        fn keep(&self, run: &History, name: &str, text: &str) {
            fs::write(self.path(&format!("files/{name}")), text).unwrap();
            run.keep(&self.place(name), How::Replaced);
        }

        fn kept(&self) -> Vec<Kept> {
            read(&self.state(), self.limits).unwrap()
        }

        /// The names of the files that are kept, and the number of contents.
        fn names(&self) -> (Vec<String>, usize) {
            let names = self.kept().into_iter().map(|k| k.path);
            let names = names.map(|p| p.file_name().unwrap().to_string_lossy().into());
            let contents = fs::read_dir(folder(&self.state())).unwrap();
            let contents = contents.filter(|e| e.as_ref().unwrap().file_name().len() == 64);
            (names.collect(), contents.count())
        }

        fn index(&self) -> PathBuf {
            index_path(&folder(&self.state()))
        }
    }

    #[test]
    fn the_same_content_is_stored_once() {
        let m = Machine::new(1_000_000);
        let run = m.run();
        m.keep(&run, "a", "one");
        m.keep(&run, "b", "one");
        m.keep(&run, "a", "two");
        m.keep(&run, "a", "one");
        // The same version again is as new as the last time.
        assert_eq!(m.names(), (vec!["b".into(), "a".into(), "a".into()], 2));
        let last = m.kept().pop().unwrap();
        assert_eq!(last.sha256, Some(sha256_hex(b"one")));
        assert_eq!(content(&m.state(), &sha256_hex(b"one")).unwrap(), b"one");
        fs::write(folder(&m.state()).join(sha256_hex(b"one")), "bad").unwrap();
        assert!(content(&m.state(), &sha256_hex(b"one")).is_err());
    }

    #[test]
    fn only_files_are_kept_and_no_link_is_followed() {
        let m = Machine::new(1_000_000);
        let run = m.run();
        fs::create_dir_all(m.path("files/dir/sub")).unwrap();
        fs::write(m.path("files/dir/sub/f"), "x").unwrap();
        fs::write(m.path("private"), "x").unwrap();
        symlink(m.path("private"), m.path("files/dir/link")).unwrap();
        run.keep(&m.place("dir"), How::Deleted);
        run.keep(&m.place("missing"), How::Deleted);
        assert_eq!(m.names(), (vec!["f".into()], 1));
        assert!(open_file(&m.path("files/dir/link")).is_err());
        nix::unistd::mkfifo(&m.path("files/pipe"), nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(open_file(&m.path("files/pipe")).unwrap().is_none());
    }

    #[test]
    fn it_does_not_grow_without_end() {
        let m = Machine::new(100_000);
        // Too large for this size, which is noted without a hash.
        m.keep(&m.run(), "large", &"x".repeat(10_001));
        assert_eq!(m.kept()[0].sha256, None);
        for i in 0..20 {
            m.keep(&m.run(), &format!("f{i}"), &format!("{i:09000}"));
        }
        let (names, contents) = m.names();
        assert!((5..8).contains(&names.len()), "{names:?}");
        assert_eq!(
            (names.last().unwrap().as_str(), contents),
            ("f19", names.len())
        );

        // One run keeps no more than fits, as it would only remove its own.
        let m = Machine::new(100_000);
        let run = m.run();
        for i in 0..20 {
            m.keep(&run, &format!("f{i}"), &format!("{i:09000}"));
        }
        assert_eq!(m.names().0.first().unwrap(), "f0");

        // Nothing at all.
        let m = Machine {
            limits: Limits {
                size: 0,
                ..m.limits
            },
            ..m
        };
        m.keep(&m.run(), "f", "x");
        assert_eq!(m.names(), (vec![], 0));
    }

    #[test]
    fn files_of_others_go_first() {
        let m = Machine::new(100_000);
        m.keep(&m.run(), "mine", "x");
        let mut theirs = m.kept().pop().unwrap();
        let run = m.run();
        let mut keeper = run.0.as_ref().unwrap().borrow_mut();
        for i in 0..100 {
            theirs.uid = 12345;
            theirs.path = m.path(&format!("files/theirs{i}"));
            keeper.add(theirs.clone()).unwrap();
        }
        let (names, _) = m.names();
        assert!(names.contains(&"mine".into()) && names.contains(&"theirs99".into()));
        assert!(!names.contains(&"theirs0".into()));
    }

    #[test]
    fn old_versions_and_damaged_lines_go() {
        let m = Machine::new(1_000_000);
        m.keep(&m.run(), "a", "1");
        m.keep(&m.run(), "b", "2");
        let mut index = Index::read(&folder(&m.state())).unwrap();
        index.kept[0].time -= Duration::from_secs(2 * 86400);
        index.write(&folder(&m.state())).unwrap();
        // Not shown, even before a run removes it.
        assert_eq!(m.names(), (vec!["b".into()], 2));
        m.run();
        assert_eq!(m.names(), (vec!["b".into()], 1));

        let mut text = fs::read(m.index()).unwrap();
        text.extend(b"{\"time\":\"20");
        fs::write(m.index(), text).unwrap();
        m.keep(&m.run(), "c", "3");
        assert_eq!(m.names().0, ["b", "c"]);
    }

    #[test]
    fn knows_which_manifest_manages_a_file() {
        let m = Machine::new(1_000_000);
        let find = |name: &str| {
            let found = manager(&m.state(), &m.path(&format!("files/{name}"))).unwrap();
            found.map(|(_, at)| at)
        };
        fs::write(m.path("init.cvl"), "").unwrap();
        fs::create_dir(m.path("files/dir")).unwrap();
        let run = m.run();
        run.declaring(|| "init.cvl:1".into());
        run.manages(&m.place("a"), false);
        run.declaring(|| "init.cvl:2".into());
        run.manages(&m.place("dir"), true);
        run.finish(true);
        assert_eq!(find("a").unwrap(), "init.cvl:1");
        assert_eq!(find("dir/sub/x").unwrap(), "init.cvl:2");
        assert_eq!(find("b"), None);

        // A run that stopped halfway says nothing about the rest.
        let run = m.run();
        run.finish(false);
        assert!(find("a").is_some());
        let run = m.run();
        run.finish(true);
        assert_eq!(find("a"), None);
    }

    #[test]
    fn sizes() {
        let bytes = |text| size(text).ok();
        assert_eq!((bytes("0"), bytes("500kB")), (Some(0), Some(500_000)));
        assert_eq!(
            (bytes("2MB"), bytes("1GB")),
            (Some(2_000_000), Some(1_000_000_000))
        );
        for wrong in [
            "",
            "100",
            "MB",
            "-1MB",
            "1.5GB",
            "1 GB",
            "1TB",
            "99999999999999GB",
        ] {
            assert_eq!(bytes(wrong), None, "{wrong}");
        }
    }
}
