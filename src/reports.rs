//! The reports of earlier runs, for `caravel reports`.
//!
//! Each is a compressed file in `reports/` in the state folder, named after when it was kept and the ID of
//! the run. Only the user who runs Caravel can read them. Keeping one never fails a run.

use std::fs::{self, DirBuilder, File};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;

use crate::config;
use crate::output;
use crate::report::Report;
use crate::state;
use crate::time::millis;

/// How long to keep reports, and how many.
#[derive(Clone, Copy)]
pub struct Limits {
    pub age: Duration,
    /// Nothing is kept if this is 0.
    pub count: usize,
}

/// A report that is kept.
pub struct Kept {
    path: PathBuf,
    /// In milliseconds since 1970.
    at: u128,
    pub run_id: String,
}

impl Kept {
    /// By its name, or `None` if this is another file, such as one that is being written.
    fn at(path: PathBuf) -> Option<Self> {
        let name = path.file_name()?.to_str()?.strip_suffix(".json.gz")?;
        let (at, run_id) = name.split_once('-')?;
        Some(Self {
            at: at.parse().ok()?,
            run_id: run_id.into(),
            path,
        })
    }

    /// The report, as JSON.
    pub fn read(&self) -> Result<Vec<u8>> {
        let mut json = vec![];
        let read = File::open(&self.path).and_then(|f| GzDecoder::new(f).read_to_end(&mut json));
        read.with_context(|| format!("reading {}", self.path.display()))?;
        Ok(json)
    }

    fn is_older_than(&self, age: Duration) -> bool {
        self.at + age.as_millis() < millis()
    }
}

fn folder(state: &Path) -> PathBuf {
    state::file(state, "reports")
}

fn all(state: &Path) -> Result<Vec<Kept>> {
    let folder = folder(state);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>(),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => Err(e),
    };
    let entries = entries.with_context(|| format!("reading {}", folder.display()))?;
    let mut all: Vec<Kept> = entries
        .iter()
        .filter_map(|entry| Kept::at(entry.path()))
        .collect();
    all.sort_by(|a, b| (b.at, &b.run_id).cmp(&(a.at, &a.run_id)));
    Ok(all)
}

/// What is kept, newest first.
pub fn list(state: &Path, limits: Limits) -> Result<Vec<Kept>> {
    let mut all = all(state)?;
    all.retain(|kept| !kept.is_older_than(limits.age));
    Ok(all)
}

/// The one report whose ID begins with `id`.
pub fn find(state: &Path, limits: Limits, id: &str) -> Result<Option<Kept>> {
    let id = id.to_ascii_lowercase();
    let mut found = list(state, limits)?;
    found.retain(|kept| kept.run_id.starts_with(&id));
    if found.len() > 1 {
        let ids: Vec<String> = found.into_iter().map(|kept| kept.run_id).collect();
        bail!("{id} is the start of several: {}", ids.join(", "));
    }
    Ok(found.pop())
}

/// Keep the report of a run, and remove those that are too old or too many.
pub fn keep(state: &Path, report: &Report) {
    let keep = || -> Result<()> {
        // Settings with a mistake may say to keep more than usual, so nothing is removed then.
        let limits = config::read().map(|config| config.reports()).ok();
        if limits.is_none_or(|limits| limits.count > 0) {
            write(state, report)?;
        }
        if let Some(limits) = limits {
            for (n, kept) in all(state)?.iter().enumerate() {
                if n >= limits.count || kept.is_older_than(limits.age) {
                    let removed = fs::remove_file(&kept.path);
                    removed.with_context(|| format!("removing {}", kept.path.display()))?;
                }
            }
        }
        Ok(())
    };
    if let Err(e) = keep() {
        let warning = output::warning();
        complain!("{warning} `caravel reports` will not have this run: {e:#}");
    }
}

fn write(state: &Path, report: &Report) -> Result<()> {
    let folder = folder(state);
    let mut builder = DirBuilder::new();
    let made = builder.recursive(true).mode(0o700).create(&folder);
    made.with_context(|| format!("creating {}", folder.display()))?;
    let mut packed = GzEncoder::new(vec![], Compression::default());
    packed.write_all(&report.json()?)?;
    let file = folder.join(format!("{:015}-{}.json.gz", millis(), report.run_id));
    output::write_file(&file, &packed.finish()?, 0o600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reports_count_and_the_newest_is_first() {
        let state = tempfile::tempdir().unwrap();
        let limits = Limits {
            age: Duration::from_secs(60),
            count: 5,
        };
        assert!(list(state.path(), limits).unwrap().is_empty());
        let folder = folder(state.path());
        fs::create_dir_all(&folder).unwrap();
        let now = millis();
        for name in [
            format!("{:015}-aaaa1.json.gz", now - 2),
            format!("{:015}-aaaa2.json.gz", now - 1),
            format!("{:015}-bbbb1.json.gz", now - 100_000),
            format!("{now:015}-cccc1.json.gz.tmp"),
            "x-dddd1.json.gz".into(),
        ] {
            fs::write(folder.join(name), "").unwrap();
        }
        let ids = |kept: Vec<Kept>| kept.into_iter().map(|k| k.run_id).collect::<Vec<_>>();
        assert_eq!(ids(list(state.path(), limits).unwrap()), ["aaaa2", "aaaa1"]);
        let find = |id| find(state.path(), limits, id);
        assert_eq!(find("AAAA2").unwrap().unwrap().run_id, "aaaa2");
        assert!(find("bbbb").unwrap().is_none());
        let error = find("aaaa").err().unwrap().to_string();
        assert!(error.contains("several: aaaa2, aaaa1"), "{error}");
    }
}
