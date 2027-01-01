//! Purging: a folder in which everything is deleted that is neither in its source nor in `keep`. It must not delete
//! what another resource writes, which would then come back on every run.
//!
//! [`Purges`] is that rule. It is applied twice. The engine does it for each declaration, also in
//! `caravel validate`, with the paths of [`Resource::writes`](super::Resource::writes) as they are
//! declared. A real run and `--check` do it again in [`Files`], with the paths that they really are:
//! links can give a file several.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::place::Place;

/// What stays in a folder that is purged.
pub struct Stays {
    pub source: Source,
    /// `None` if the declaration has no such list.
    pub keep: Option<Keep>,
}

/// Where the content of the folder comes from.
pub enum Source {
    /// There is none.
    Nowhere,
    /// From this folder.
    Folder(PathBuf),
    /// These paths are in it, which a run has just counted.
    Counted(BTreeSet<PathBuf>),
}

/// The entries of `keep`, as paths in the folder.
pub struct Keep(pub Vec<PathBuf>);

impl Keep {
    /// Whether it is an entry, or in one.
    pub fn has(&self, inside: &Path) -> bool {
        self.0.iter().any(|entry| inside.starts_with(entry))
    }

    /// Whether an entry is in it, so that it has to stay too.
    pub fn is_below(&self, inside: &Path) -> bool {
        self.0.iter().any(|entry| entry.starts_with(inside))
    }
}

impl Stays {
    fn has(&self, inside: &Path) -> bool {
        let from_source = match &self.source {
            Source::Nowhere => false,
            Source::Folder(source) => fs::symlink_metadata(source.join(inside)).is_ok(),
            Source::Counted(paths) => paths.contains(inside),
        };
        let kept = |keep: &Keep| keep.has(inside) || keep.is_below(inside);
        from_source || self.keep.as_ref().is_some_and(kept)
    }
}

/// A folder that is purged.
struct Purge {
    stays: Stays,
    /// Where it was declared, as it is said in messages, such as ` at init.cvl:3`.
    at: String,
}

/// The folders that are purged, and what is written.
#[derive(Default)]
pub struct Purges {
    folders: BTreeMap<PathBuf, Vec<Purge>>,
    written: BTreeSet<PathBuf>,
}

impl Purges {
    /// Something writes `path`.
    pub fn write(&mut self, path: PathBuf) -> Result<()> {
        // Only the folders that it is in, so that a large manifest takes no longer for each.
        for folder in path.ancestors().skip(1) {
            for purge in self.folders.get(folder).into_iter().flatten() {
                refuse(&path, folder, purge)?;
            }
        }
        self.written.insert(path);
        Ok(())
    }

    /// What does not stay in `folder` is deleted.
    pub fn purge(&mut self, folder: PathBuf, stays: Stays, at: String) -> Result<()> {
        let purge = Purge { stays, at };
        // Paths are sorted by their parts, so what is in a folder comes right after it.
        let inside = self.written.range(folder.clone()..);
        for path in inside.take_while(|path| path.starts_with(&folder)) {
            refuse(path, &folder, &purge)?;
        }
        let all = self.folders.entry(folder).or_default();
        // These were counted a moment ago, and an earlier step can have changed the source since.
        if matches!(purge.stays.source, Source::Counted(_)) {
            all.clear();
        }
        all.push(purge);
        Ok(())
    }
}

fn refuse(path: &Path, folder: &Path, purge: &Purge) -> Result<()> {
    match path.strip_prefix(folder) {
        Ok(inside) if !inside.as_os_str().is_empty() && !purge.stays.has(inside) => bail!(
            "{} is declared, but {} is purged{} and neither its source nor its keep has that file; add it \
             to one of them, or do not purge",
            path.display(),
            folder.display(),
            purge.at
        ),
        _ => Ok(()),
    }
}

/// The same rule by the real paths, for a run that looks at the system.
#[derive(Default)]
pub struct Files(RefCell<Purges>);

impl Files {
    /// Something is declared at `place`.
    pub(crate) fn claim(&self, place: &Place) -> Result<()> {
        self.0.borrow_mut().write(place.real())
    }

    /// Everything in `folder`, a path without links, is deleted, apart from `wanted` and `keep`.
    pub(super) fn purge(
        &self,
        folder: PathBuf,
        wanted: BTreeSet<PathBuf>,
        keep: Option<Keep>,
    ) -> Result<()> {
        let source = Source::Counted(wanted);
        let mut purges = self.0.borrow_mut();
        purges.purge(folder, Stays { source, keep }, String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn only(paths: &[&str]) -> Stays {
        Stays {
            source: Source::Counted(paths.iter().map(PathBuf::from).collect()),
            keep: None,
        }
    }

    #[test]
    fn whichever_comes_first_a_purge_spares_only_what_stays() {
        let said = |result: Result<()>| result.map_err(|e| e.to_string());
        let mut first = Purges::default();
        first
            .purge("/a/b".into(), only(&["f"]), " at x:1".into())
            .unwrap();
        for fine in ["/a/b", "/a/b/f", "/a/bc", "/a", "/a/b.d/x"] {
            first.write(fine.into()).unwrap();
        }
        let error = said(first.write("/a/b/d/g".into())).unwrap_err();
        assert!(
            error.starts_with("/a/b/d/g is declared, but /a/b is purged at x:1 and"),
            "{error}"
        );

        for (path, refused) in [
            ("/a/b/f", false),
            ("/a/b/d/g", true),
            ("/a/b.d/x", false),
            ("/a/b", false),
        ] {
            let mut after = Purges::default();
            // Next to the folder in the order of the text, though not in it.
            for other in ["/a/b!", "/a/b.d", "/a/a/z", path] {
                after.write(other.into()).unwrap();
            }
            let purged = after.purge("/a/b".into(), only(&["f"]), String::new());
            assert_eq!(purged.is_err(), refused, "{path}");
        }
        // The whole of a tree, from its top.
        let mut root = Purges::default();
        root.write("/etc/x".into()).unwrap();
        assert!(root.purge("/".into(), only(&[]), String::new()).is_err());
    }

    #[test]
    fn a_folder_declared_again_goes_by_its_new_content() {
        let mut purges = Purges::default();
        purges.purge("/a".into(), only(&[]), String::new()).unwrap();
        purges
            .purge("/a".into(), only(&["f"]), String::new())
            .unwrap();
        purges.write("/a/f".into()).unwrap();
        // With two sources, each copy deletes what only the other has.
        let two = tempfile::tempdir().unwrap();
        let source = |name: &str| {
            let dir = two.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join(name), "").unwrap();
            Stays {
                source: Source::Folder(dir),
                keep: None,
            }
        };
        purges
            .purge("/s".into(), source("x"), String::new())
            .unwrap();
        purges
            .purge("/s".into(), source("y"), String::new())
            .unwrap();
        assert!(purges.write("/s/x".into()).is_err() && purges.write("/s/y".into()).is_err());
    }
}
