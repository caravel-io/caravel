//! What Caravel remembers between runs, and the lock that keeps two runs apart.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::Uid;
use time::{OffsetDateTime, UtcOffset};

use crate::command;
use crate::config;
use crate::output;
use crate::resource::common::sha256_hex;

/// Where root keeps it.
pub const SYSTEM: &str = "/var/lib/caravel";

/// The folder for all of this.
pub fn dir() -> Result<PathBuf> {
    if let Some(dir) = config::read()?.state_dir {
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

/// Held during a run that may change something. The system lets go of it when Caravel ends, however
/// that happens.
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Get the lock, after the run that has it. Only one may wait, so that they cannot pile up.
    /// `doing` is what the others are told.
    pub fn take(dir: &Path, doing: &str) -> Result<Self> {
        let mut run = open(&dir.join("run.lock"))?;
        if !lock(&run)? {
            let next = open(&dir.join("next.lock"))?;
            let busy = describe(&dir.join("run.lock"));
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
        let file = open(&dir.join(name))?;
        Ok(lock(&file)?.then_some(Self { _file: file }))
    }
}

/// What the run that is going now is doing, if there is one.
pub fn going(dir: &Path) -> Result<Option<String>> {
    let path = dir.join("run.lock");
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

/// Read a length of time such as `30m`.
pub fn time(text: &str) -> Result<Duration> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "s" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => 0,
    };
    let seconds = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
    // At most a century, so that a sum with it cannot overflow.
    match seconds.filter(|s| (1..=36_500 * 86400).contains(s)) {
        Some(seconds) => Ok(Duration::from_secs(seconds)),
        None => bail!("{text:?} is not a length of time; write it as 45s, 30m, 2h or 1d"),
    }
}

/// A moment, in the time zone of this machine if that is known.
pub fn readable(time: OffsetDateTime) -> String {
    let local = time.to_offset(UtcOffset::local_offset_at(time).unwrap_or(UtcOffset::UTC));
    let today = OffsetDateTime::now_utc().to_offset(local.offset()).date();
    let clock = format!("{:02}:{:02}", local.hour(), local.minute());
    let zone = if local.offset().is_utc() { " UTC" } else { "" };
    match local.date() == today {
        true => format!("{clock}{zone}"),
        false => format!("{} {clock}{zone}", local.date()),
    }
}

/// A length of time, in its largest unit.
pub fn short(time: Duration) -> String {
    match time.as_secs() {
        s @ 0..120 => format!("{s} s"),
        s @ 120..7200 => format!("{} min", s / 60),
        s @ 7200..172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86400),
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
}

impl Owed {
    pub fn read(dir: Option<&Path>) -> Result<Self> {
        let Some(dir) = dir else {
            return Ok(Self::default());
        };
        let file = dir.join("owed.json");
        let resources = match fs::read(&file) {
            // Damaged by hand, or by a full disk: the only loss is what this is for.
            Ok(text) => serde_json::from_slice(&text).unwrap_or_else(|e| {
                complain!("{} {}: {e}", output::warning(), file.display());
                BTreeMap::new()
            }),
            Err(e) if e.kind() == ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        Ok(Self {
            file: Some(file),
            resources,
        })
    }

    /// A name for a resource that does not give away what it is called, as that may be a secret.
    pub fn id(kind: &str, name: &str) -> String {
        sha256_hex(format!("{kind}\0{name}").as_bytes())
    }

    pub fn has(&self, id: &str) -> bool {
        self.resources.contains_key(id)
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
        let written = serde_json::to_vec_pretty(&self.resources)
            .map_err(Into::into)
            .and_then(|text| output::write_file(file, &text, 0o600));
        // Not a reason to stop: the resource itself is as declared.
        if let Err(e) = written {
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
            let next = open(&dir.join("next.lock")).unwrap();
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
        assert!(read().has(&a) && read().has(&b));
        read().done([&a]);
        assert!(!read().has(&a) && read().has(&b));
        // Without a folder, nothing is remembered.
        let mut none = Owed::read(None).unwrap();
        none.add(&a, String::new());
        assert!(!none.has(&a));
    }

    #[test]
    fn lengths_of_time() {
        let short = |s| short(Duration::from_secs(s));
        assert_eq!((short(40), short(130)), ("40 s".into(), "2 min".into()));
        assert_eq!(
            (short(9000), short(200_000)),
            ("2 h".into(), "2 days".into())
        );
        let seconds = |text| time(text).map(|t| t.as_secs()).ok();
        assert_eq!((seconds("45s"), seconds("30m")), (Some(45), Some(1800)));
        assert_eq!(seconds("30min"), Some(1800));
        assert_eq!((seconds("2h"), seconds("1d")), (Some(7200), Some(86400)));
        for wrong in ["", "0s", "5", "m", "-1m", "1.5h", "2 h", "1w", "9999999d"] {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
    }
}
