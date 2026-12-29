//! What Caravel remembers between runs, and the lock that keeps two runs apart.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::Uid;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::command;
use crate::config;
use crate::output;
use crate::resource::common::sha256_hex;
use crate::time::short;

/// Where root keeps it.
pub const SYSTEM: &str = "/var/lib/caravel";

/// The folder for this, for the last report of the agent, and for the code it downloaded.
pub fn dir() -> Result<PathBuf> {
    folder(config::read()?.state_dir)
}

/// The same if the settings hold a mistake, as far as they can be read.
pub fn dir_despite_mistakes() -> Result<PathBuf> {
    folder(config::state_dir_despite_mistakes())
}

fn folder(set: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(dir) = set {
        return Ok(dir);
    }
    if Uid::effective().is_root() {
        return Ok(SYSTEM.into());
    }
    if let Some(dir) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Ok(Path::new(&dir).join("caravel"));
    }
    let home = std::env::home_dir().context("you have no home folder; set state_dir")?;
    Ok(home.join(".local/state/caravel"))
}

/// Where something to remember is, in the folder [`dir`]. All of it is in one folder there, apart
/// from what people look at.
pub fn file(dir: &Path, name: &str) -> PathBuf {
    dir.join("state").join(name)
}

/// Give what a run started by cron left in the folder [`dir`] its usual labels. SELinux has a type of its
/// own for whatever cron makes below `/var/lib`, and this is not of cron.
pub fn label(dir: &Path) {
    let context = fs::read_to_string("/proc/self/attr/current").unwrap_or_default();
    if context.contains("cron")
        && dir.exists()
        && let Err(e) = caravel_devkit::file::label(dir)
    {
        complain!("{} {e:#}", output::warning());
    }
}

/// Held during a run that may change something. The system lets go of it when Caravel ends, however
/// that happens.
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Get the lock, after the run that has it. Only one may wait, so that they cannot pile up.
    /// `doing` is what the others are told.
    pub fn take(dir: &Path, doing: &str) -> Result<Self> {
        let mut run = open(&file(dir, "run.lock"))?;
        if !lock(&run)? {
            let next = open(&file(dir, "next.lock"))?;
            let busy = describe(&file(dir, "run.lock"));
            if !lock(&next)? {
                bail!("{busy}, and another run is waiting; try again later");
            }
            complain!("waiting: {busy}");
            while !lock(&run)? {
                command::pause(Duration::from_millis(200))?;
            }
        }
        run.set_len(0)?;
        run.rewind()?;
        run.write_all(doing.as_bytes())?;
        Ok(Self { _file: run })
    }
}

impl Lock {
    /// Another lock, for what there can be only one of. `None` if someone has it.
    pub fn only(dir: &Path, name: &str) -> Result<Option<Self>> {
        let file = open(&file(dir, name))?;
        Ok(lock(&file)?.then_some(Self { _file: file }))
    }
}

/// What the run that is going now is doing, if there is one.
pub fn going(dir: &Path) -> Result<Option<String>> {
    let path = file(dir, "run.lock");
    Ok(match lock(&open(&path)?)? {
        true => None,
        false => Some(describe(&path)),
    })
}

/// Open a file to lock, readable only by its owner: whoever can open it can lock it, and so keep
/// everyone else waiting.
fn open(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| {
            let (dir, file) = (dir.display(), config::path().display());
            format!("creating {dir}; set state_dir in {file} to use another")
        })?;
    }
    let mut options = File::options();
    options.create(true).truncate(false).write(true).mode(0o600);
    let file = options.open(path);
    file.with_context(|| format!("opening {}", path.display()))
}

fn lock(file: &File) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(e)) => Err(e).context("locking"),
    }
}

/// What the run that has the lock is doing. It wrote that when it began.
fn describe(path: &Path) -> String {
    let doing = fs::read_to_string(path).unwrap_or_default();
    let doing = match doing.trim() {
        "" => "another run is going",
        doing => doing,
    };
    let began = fs::metadata(path).and_then(|meta| meta.modified()).ok();
    match began.and_then(|began| began.elapsed().ok()) {
        Some(ago) => format!("{doing} (began {} ago)", short(ago)),
        None => doing.into(),
    }
}

/// A small file of what is remembered. Empty if there is none.
pub fn read_map<T: DeserializeOwned + Default>(file: &Path) -> Result<T> {
    match fs::read(file) {
        // Damaged by hand, or by a full disk: the only loss is what the file is for.
        Ok(text) => Ok(serde_json::from_slice(&text).unwrap_or_else(|e| {
            complain!("{} {}: {e}", output::warning(), file.display());
            T::default()
        })),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

pub fn write_map(file: &Path, map: &impl Serialize) -> Result<()> {
    write(file, map, 0o600)
}

/// A file in the folder for this, or `None` if there is none.
pub fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match fs::read(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let value = serde_json::from_slice(&text);
    value.with_context(|| format!("reading {}", path.display()))
}

/// Write such a file. One that everyone may read holds no messages of commands: those are in the report.
pub fn write(path: &Path, value: &impl Serialize, mode: u32) -> Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    }
    output::write_file(path, &serde_json::to_vec_pretty(value)?, mode)
}

/// Where downloaded files came from, for those without a `sha256`. By path, with a hash of the
/// address and of the content: if either changes, so does that. A hash, as the address may hold a
/// password.
pub struct Origins {
    file: PathBuf,
    files: BTreeMap<String, String>,
}

impl Origins {
    pub fn read(dir: &Path) -> Result<Self> {
        let file = file(dir, "downloads.json");
        let files = read_map(&file)?;
        Ok(Self { file, files })
    }

    fn origin(address: &str, sha256: &str) -> String {
        sha256_hex(format!("{address}\n{sha256}").as_bytes())
    }

    /// Whether the file, with this content, came from this address.
    pub fn is(&self, path: &Path, address: &str, sha256: &str) -> bool {
        let noted = self.files.get(&*path.to_string_lossy());
        noted.is_some_and(|noted| *noted == Self::origin(address, sha256))
    }

    pub fn note(&mut self, path: &Path, address: &str, sha256: &str) -> Result<()> {
        let path = path.to_string_lossy().into_owned();
        self.files.insert(path, Self::origin(address, sha256));
        write_map(&self.file, &self.files)
    }
}

/// The resources that changed, and whose `on_change` has not run yet. If a run stops before that,
/// the next one sees no change, and would never reload the service.
///
/// It is written as soon as something changes, so that not even a power cut loses it.
#[derive(Default)]
pub struct Owed {
    /// `None` if nothing is remembered, as in tests.
    file: Option<PathBuf>,
    /// By [`Owed::id`], with where each was declared, for people who look at the file.
    resources: BTreeMap<String, String>,
    /// Those of earlier runs.
    before: BTreeSet<String>,
}

impl Owed {
    pub fn read(dir: Option<&Path>) -> Result<Self> {
        let Some(dir) = dir else {
            return Ok(Self::default());
        };
        let file = file(dir, "owed.json");
        let resources: BTreeMap<_, _> = read_map(&file)?;
        Ok(Self {
            file: Some(file),
            before: resources.keys().cloned().collect(),
            resources,
        })
    }

    /// A name for a resource that does not give away what it is called, as that may be a secret.
    pub fn id(kind: &str, name: &str) -> String {
        sha256_hex(format!("{kind}\0{name}").as_bytes())
    }

    /// Whether an earlier run left it, and this one has not dealt with it.
    pub fn was(&self, id: &str) -> bool {
        self.before.contains(id) && self.resources.contains_key(id)
    }

    pub fn add(&mut self, id: &str, declared: String) {
        if self.file.is_some() && self.resources.insert(id.into(), declared).is_none() {
            self.write();
        }
    }

    /// Forget those that are no longer owed.
    pub fn done<'a>(&mut self, ids: impl IntoIterator<Item = &'a String>) {
        let before = self.resources.len();
        for id in ids {
            self.resources.remove(id);
        }
        if self.resources.len() != before {
            self.write();
        }
    }

    fn write(&self) {
        let Some(file) = &self.file else { return };
        // Not a reason to stop: the resource itself is as declared.
        if let Err(e) = write_map(file, &self.resources) {
            complain!("{} {e:#}", output::warning());
        }
    }
}

/// The resources that changed in runs that did not get to the end, for `restart_if` and `reload_if`: the
/// service may not have been declared yet when the run stopped, and the next run sees no change.
#[derive(Default)]
pub struct Unsettled {
    /// `None` if nothing is remembered.
    file: Option<PathBuf>,
    /// By [`Owed::id`], with the services that have dealt with the change since.
    changes: BTreeMap<String, BTreeSet<String>>,
    before: BTreeMap<String, BTreeSet<String>>,
}

impl Unsettled {
    pub fn read(dir: Option<&Path>) -> Result<Self> {
        let file = dir.map(|dir| file(dir, "unsettled.json"));
        let changes: BTreeMap<_, _> = match &file {
            Some(file) => read_map(file)?,
            None => BTreeMap::new(),
        };
        Ok(Self {
            file,
            before: changes.clone(),
            changes,
        })
    }

    pub fn changed(&mut self, id: String) {
        self.changes.insert(id, BTreeSet::new());
    }

    /// Whether one of these changed, and `service` has not dealt with it.
    pub fn is_missed(&self, ids: &[String], service: &str) -> bool {
        let mut changes = ids.iter().filter_map(|id| self.changes.get(id));
        changes.any(|settled| !settled.contains(service))
    }

    pub fn settle(&mut self, ids: &[String], service: &str) {
        for id in ids {
            if let Some(settled) = self.changes.get_mut(id) {
                settled.insert(service.into());
            }
        }
    }

    /// The run is over. If it got to the end, nothing of what it `declared` is left to do.
    pub fn finish(&mut self, declared: Option<&HashSet<String>>) {
        if let Some(declared) = declared {
            self.changes.retain(|id, _| !declared.contains(id));
        }
        let Some(file) = self.file.as_ref().filter(|_| self.changes != self.before) else {
            return;
        };
        // Not a reason to fail: the resources themselves are as declared.
        if let Err(e) = write_map(file, &self.changes) {
            complain!("{} {e:#}", output::warning());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_runs_and_one_waits() {
        let dir = tempfile::TempDir::new().unwrap();
        let dir = dir.path();
        output::silence();
        let first = Lock::take(dir, "the first is running").unwrap();
        std::thread::scope(|scope| {
            let second = scope.spawn(|| Lock::take(dir, "the second is running").map(drop));
            let next = open(&file(dir, "next.lock")).unwrap();
            // Until the second waits.
            while lock(&next).unwrap() {
                next.unlock().unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            let error = Lock::take(dir, "").map(drop).unwrap_err().to_string();
            assert!(error.contains("the first is running (began"), "{error}");
            assert!(error.contains("another run is waiting"), "{error}");
            drop(first);
            second.join().unwrap().unwrap();
        });
        Lock::take(dir, "").map(drop).unwrap();
    }

    #[test]
    fn owed_survives_and_is_forgotten() {
        let dir = tempfile::TempDir::new().unwrap();
        let read = || Owed::read(Some(dir.path())).unwrap();
        let (a, b) = (Owed::id("File", "/a"), Owed::id("File", "/b"));
        let mut owed = read();
        owed.add(&a, "x.cvl:1".into());
        owed.add(&b, "x.cvl:2".into());
        assert!(read().was(&a) && read().was(&b));
        read().done([&a]);
        assert!(!read().was(&a) && read().was(&b));
        // Without a folder, nothing is remembered.
        let mut none = Owed::read(None).unwrap();
        none.add(&a, String::new());
        assert!(!none.was(&a));
    }

    #[test]
    fn origins_are_remembered() {
        let dir = tempfile::TempDir::new().unwrap();
        let read = || Origins::read(dir.path()).unwrap();
        let (path, address) = (Path::new("/a"), "https://ann:pw@example.org/a");
        assert!(!read().is(path, address, "1"));
        read().note(path, address, "1").unwrap();
        read().note(Path::new("/b"), address, "2").unwrap();
        assert!(read().is(path, address, "1") && !read().is(path, address, "2"));
        assert!(!read().is(path, "https://example.org/a", "1"));
        let text = fs::read_to_string(file(dir.path(), "downloads.json")).unwrap();
        assert!(!text.contains("pw"), "{text}");
        // A damaged file only means that they are downloaded again.
        output::silence();
        fs::write(file(dir.path(), "downloads.json"), "{").unwrap();
        assert!(!read().is(path, address, "1"));
    }
}
