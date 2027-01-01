//! Copying a folder, for a `File` with `ensure = "directory"` and a `source`. Each thing in it is a `File`
//! of its own.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde_json::Value;

use super::{Ensure, File, delete, kind_of, mode_string, refuse_system_at, replaced};
use crate::history::How;
use crate::place::Place;
use crate::report::Change;
use crate::resource::{Context, Resource, mount};
use crate::secrets::ENCRYPTED_EXTENSION;

impl File {
    /// What a source folder holds, as declarations by relative path, directories before
    /// what is in them.
    fn folder(&self, ctx: &Context) -> Result<Vec<(String, File)>> {
        let source = ctx
            .base_dir
            .join(self.source.as_deref().context("no source")?);
        if source.is_file() {
            bail!(
                "source {} is a file; with ensure = \"directory\" it must be a folder",
                source.display()
            );
        }
        let mut found = vec![];
        self.read_folder(&source, "", &mut found)?;
        Ok(found)
    }

    fn read_folder(
        &self,
        source: &Path,
        inside: &str,
        found: &mut Vec<(String, File)>,
    ) -> Result<()> {
        for (name, kind) in entries(source, source)? {
            let from = source.join(&name);
            let name = name
                .to_str()
                .with_context(|| format!("the name of {} is not UTF-8", from.display()))?;
            let item = format!("{inside}{name}");
            let mut file = File {
                path: self.clean().join(&item),
                owner: self.owner.clone(),
                group: self.group.clone(),
                sensitive: self.sensitive,
                force: self.force,
                nested: true,
                ..File::default()
            };
            if kind.is_symlink() {
                let target = fs::read_link(&from)
                    .with_context(|| format!("reading the link {}", from.display()))?;
                file.ensure = Ensure::Link;
                let target = target.to_str().map(str::to_string);
                let target = target
                    .with_context(|| format!("the target of {} is not UTF-8", from.display()))?;
                file.target = Some(target);
                found.push((item, file));
            } else if kind.is_dir() {
                file.ensure = Ensure::Directory;
                file.mode = self.mode_bits()?.map(mode_string);
                let below = format!("{item}/");
                found.push((item, file));
                self.read_folder(&from, &below, found)?;
            } else if from.extension().is_some_and(|e| e == ENCRYPTED_EXTENSION) {
                bail!(
                    "{} is encrypted, and copying a folder does not decrypt; keep it outside \
                     the folder and declare a File for it",
                    from.display()
                );
            } else if kind.is_file() {
                file.mode = self.mode.clone();
                let mode = fs::metadata(&from).map(|m| m.mode());
                let mode = mode.with_context(|| format!("reading {}", from.display()))?;
                file.executable = mode & 0o100 != 0;
                file.source = Some(from);
                found.push((item, file));
            } else {
                bail!("{} is not a file, directory or link", from.display());
            }
        }
        Ok(())
    }

    pub(super) fn check_folder(&self, ctx: &Context, changes: &mut Vec<Change>) -> Result<()> {
        let mut folder = match self.folder(ctx) {
            Ok(folder) => folder,
            // An earlier step may create the source. What is wrong with one that is there is no reason to wait.
            Err(e) if ctx.may_be_supplied() && is_missing(&e) => {
                changes.push(Change::new("content", Value::Null, Value::Null));
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        self.refuse_itself(ctx)?;
        if self.purge {
            let wanted = folder.iter().map(|(item, _)| PathBuf::from(item)).collect();
            ctx.files.purge(self.leads_to()?, wanted)?;
        }
        // Directories that take the place of something else. What is in them comes later.
        let mut fresh: HashSet<PathBuf> = HashSet::new();
        if self.fresh || replaced(changes).is_some() {
            fresh.insert(self.clean());
        }
        for (item, file) in &mut folder {
            file.fresh = file.path.parent().is_some_and(|dir| fresh.contains(dir));
            let found = file.check(ctx)?;
            if file.ensure == Ensure::Directory && (file.fresh || replaced(&found).is_some()) {
                fresh.insert(file.path.clone());
            }
            changes.extend(found.into_iter().map(|c| c.of(item)));
        }
        for (item, path, meta) in self.extras(&folder, &fresh)? {
            // An earlier step may unmount it.
            ctx.need(check_deletable(&Place::find(&path)?, &meta))?;
            changes.push(Change::new("ensure", kind_of(&meta), "absent").of(&item));
        }
        Ok(())
    }

    /// A folder copied into itself would grow with every run, and purging one would delete its source.
    fn refuse_itself(&self, ctx: &Context) -> Result<()> {
        let source = self.source.as_deref().context("no source")?;
        let from = fs::canonicalize(ctx.base_dir.join(source))
            .with_context(|| format!("reading the folder {}", source.display()))?;
        let to = self.leads_to()?;
        if from.starts_with(&to) || to.starts_with(&from) {
            bail!(
                "{} and its source {} must not be in each other",
                self.path.display(),
                from.display()
            );
        }
        Ok(())
    }

    /// Where the folder really is, or will be.
    fn leads_to(&self) -> Result<PathBuf> {
        let path = self.clean();
        // With `force`, a link is replaced.
        if !self.force
            && let Some(real) = Place::folder(&path)?
        {
            return Ok(real);
        }
        Ok(Place::find(&path)?.real())
    }

    pub(super) fn apply_folder(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
        let folder = self.folder(ctx)?;
        let of = |item: &str| -> Vec<Change> {
            let mine = |c: &&Change| c.item.as_deref() == Some(item);
            changes.iter().filter(mine).cloned().collect()
        };
        for (item, file) in &folder {
            let changes = of(item);
            if !changes.is_empty() {
                file.apply_one(ctx, &changes)?;
            }
        }
        for (item, path, meta) in self.extras(&folder, &HashSet::new())? {
            // Only what was reported.
            if of(&item).is_empty() {
                continue;
            }
            let place = Place::find(&path)?;
            let at = place.path()?;
            check_deletable(&place, &meta)?;
            ctx.history.keep(&place, How::Deleted);
            delete(&at, &meta).with_context(|| format!("removing {}", path.display()))?;
        }
        Ok(())
    }

    /// What `purge` deletes, apart from what is in the directories `fresh`: name in the report, path and
    /// metadata.
    fn extras(
        &self,
        folder: &[(String, File)],
        fresh: &HashSet<PathBuf>,
    ) -> Result<Vec<(String, PathBuf, fs::Metadata)>> {
        let mut extras = vec![];
        if !self.purge {
            return Ok(extras);
        }
        let root = self.clean();
        let wanted: HashSet<&Path> = folder.iter().map(|(_, f)| f.path.as_path()).collect();
        let below = (folder.iter())
            .filter(|(_, f)| f.ensure == Ensure::Directory)
            .map(|(_, f)| &f.path);
        let dirs = std::iter::once(&root).chain(below);
        for dir in dirs.filter(|dir| !fresh.contains(*dir)) {
            refuse_system_at(dir)?;
            // Any name in it leads to the directory, by a safe walk.
            let place = Place::find(&dir.join("any"))?;
            if !place.has_parent() {
                continue;
            }
            for (name, _) in entries(&place.parent()?, dir)? {
                let path = dir.join(name);
                if wanted.contains(path.as_path()) {
                    continue;
                }
                if let Some(meta) = Place::find(&path)?.lstat()? {
                    let item = path.strip_prefix(&root)?.display().to_string();
                    extras.push((item, path, meta));
                }
            }
        }
        Ok(extras)
    }
}

/// The names in a directory, in order, and what each is without following links. `shown` is
/// the path to name in an error.
fn entries(dir: &Path, shown: &Path) -> Result<Vec<(OsString, fs::FileType)>> {
    let read = || -> std::io::Result<Vec<_>> {
        fs::read_dir(dir)?
            .map(|entry| entry.and_then(|e| Ok((e.file_name(), e.file_type()?))))
            .collect()
    };
    let mut found = read().with_context(|| format!("reading the folder {}", shown.display()))?;
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// Whether an error is that something is not there.
fn is_missing(e: &anyhow::Error) -> bool {
    let mut causes = e.chain().filter_map(|e| e.downcast_ref::<io::Error>());
    causes.any(|e| e.kind() == io::ErrorKind::NotFound)
}

/// Whether what is at `place` can be deleted, with all that is in it.
pub(super) fn check_deletable(place: &Place, meta: &fs::Metadata) -> Result<()> {
    let path = place.declared();
    if meta.is_dir() {
        // Also if the path that was declared leads there by a link.
        refuse_system_at(path)?;
        return refuse_mounts(&place.path()?, path, meta.dev());
    }
    // A single file can be a mount too.
    if !meta.is_symlink() && mount::is_at(path)? {
        bail!("not deleting {}: it is a mount point", path.display());
    }
    Ok(())
}

/// Fail if a directory about to be deleted is a mount point or has one in it, as deleting would
/// empty that too. `at` is the path to work with and `shown` the one to name.
pub(in crate::resource) fn refuse_mounts(at: &Path, shown: &Path, device: u64) -> Result<()> {
    if mount::is_at(shown)? {
        bail!("not deleting {}: it is a mount point", shown.display());
    }
    // Finds a bind mount from the same device too, which the walk cannot.
    if let Some(inside) = mount::below(shown)? {
        bail!("not deleting {}: it is a mount point", inside.display());
    }
    refuse_devices(at, shown, device)
}

fn refuse_devices(at: &Path, shown: &Path, device: u64) -> Result<()> {
    for (name, kind) in entries(at, shown)? {
        if kind.is_dir() {
            let (at, shown) = (at.join(&name), shown.join(&name));
            if fs::symlink_metadata(&at)?.dev() != device {
                bail!("not deleting {}: it is a mount point", shown.display());
            }
            refuse_devices(&at, &shown, device)?;
        }
    }
    Ok(())
}
