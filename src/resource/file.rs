use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::fs::chown;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown, lchown, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::{Gid, Group, Uid, User};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use xattr::FileExt;

use super::common::{SENSITIVE, check_path, clean, find_group, find_user, parse_mode, sha256_hex};
use super::{Context, Resource, State, mount};
use crate::command;
use crate::output::{self, Colour, Stream};
use crate::place::Place;
use crate::report::Change;
use crate::secrets::ENCRYPTED_EXTENSION;

/// Files larger than this are not returned to Lua as `content`.
const MAX_CONTENT: u64 = 1024 * 1024;
const COMMAND_TIMEOUT: Option<Duration> = Some(Duration::from_secs(300));
#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
    Directory,
    Link,
}

/// A file, directory or symbolic link.
///
/// A relative `source` or `template` starts at the base: the project's top directory, or
/// the folder a single manifest is in. With none of `content`, `source` and `template`, an
/// existing file keeps its content and a missing one is created empty.
///
/// Parent directories are not created: declare them first. `"absent"` removes only
/// empty directories. A symlink is never written through: declare its target. A link
/// does not replace a file or directory; remove that first. Changing the owner or group
/// clears setuid and setgid unless `mode` sets them.
///
/// Symlinks among the directories of `path` are followed only if no other user could have
/// made them, so `/var/run` works but a link in someone's home directory is an error.
///
/// With `ensure = "directory"` and a `source` folder, the folder is copied with all its
/// files, directories and links. `owner`, `group` and `mode` apply to all of it. Other
/// files in the directory are left alone unless `purge` is set.
///
/// ```lua
/// caravel.core.File{
///   path = "/etc/sudoers.d/ops",
///   content = "%ops ALL=(ALL) ALL\n",
///   mode = "0440",
///   validate = "visudo -cf %s",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Absolute path.
    pub path: PathBuf,
    /// What should be at the path. Defaults to `"present"`, a regular file.
    #[serde(default)]
    pub ensure: Ensure,
    /// Text of the file. Only one of `content`, `source` and `template`.
    pub content: Option<String>,
    /// File to copy the content from, such as `"files/motd"`. A source ending in `.age` is
    /// decrypted, and the file is then treated as `sensitive`. With `ensure = "directory"`,
    /// a folder to copy with everything in it.
    pub source: Option<PathBuf>,
    // The engine turns `template` and `vars` into `content` before this is read, as only it
    // can run Lua: see `render_template` in `src/engine/params.rs`.
    /// Template to build the content from, such as `"templates/app.conf.tmpl"`.
    pub template: Option<String>,
    /// Values the template can use, by name.
    #[schemars(extend("x-luau" = "{ [string]: any }", "x-type" = "table"))]
    pub vars: Option<serde_json::Value>,
    /// User name.
    pub owner: Option<String>,
    /// Group name.
    pub group: Option<String>,
    /// Octal string such as `"0644"`. New files default to `"0644"`, or `"0600"` if they
    /// hold a decrypted secret, and directories to `"0755"`. When copying a folder this is
    /// the mode of the files; directories can also be entered by whoever can read them, so
    /// `"0640"` gives them `"0750"`.
    pub mode: Option<String>,
    /// Where a link points. Required with `ensure = "link"`.
    pub target: Option<String>,
    /// Command that must succeed before new content is put in place. `%s` is the file
    /// to check; do not quote it. Not run in check mode.
    pub validate: Option<String>,
    /// Show no diff, and record no content hashes in the report.
    #[serde(default)]
    #[schemars(extend("x-meta" = true))]
    pub sensitive: bool,
    /// `false` writes the content only when the file does not exist.
    pub replace: Option<bool>,
    /// When copying a folder, delete whatever is in the directory but not in `source`.
    #[serde(default)]
    pub purge: bool,
    // Other resources also build a `File`, to write files the same way. They call `check` and
    // `apply` but not `validate`, so they must check what comes from the user themselves. The
    // fields below are only for them.
    /// Part of a folder being copied, so its directory is there or about to be.
    #[serde(skip)]
    pub(super) nested: bool,
    /// Content from another resource, which need not be text.
    #[serde(skip)]
    pub(super) bytes: Option<Vec<u8>>,
}

/// What a `File` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct FileHandle {
    /// The normalised path.
    path: String,
    /// `"present"`, `"directory"`, `"link"`, `"special"` or `"absent"`.
    ensure: String,
    /// Owning user.
    owner: Option<String>,
    /// Owning group.
    group: Option<String>,
    /// Octal mode such as `"0644"`.
    mode: Option<String>,
    /// Size in bytes; files only.
    size: Option<u64>,
    /// SHA-256 of the content; files up to 1 MiB.
    sha256: Option<String>,
    /// The content of a text file up to 1 MiB.
    content: Option<String>,
    /// Where a symbolic link points.
    target: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

/// Set ownership and mode on the object at `path` itself. The descriptor pins the inode,
/// so swapping the path for a symlink cannot redirect the change.
#[cfg(target_os = "linux")]
fn set_metadata(path: &Path, uid: Option<u32>, gid: Option<u32>, mode: Option<u32>) -> Result<()> {
    // O_PATH needs no read permission; the change goes through the /proc link to it.
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_PATH | nix::libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    if handle.metadata()?.file_type().is_symlink() {
        bail!("{} became a symlink", path.display());
    }
    let pinned = format!("/proc/self/fd/{}", handle.as_raw_fd());
    if uid.is_some() || gid.is_some() {
        chown(&pinned, uid, gid)
            .with_context(|| format!("changing owner of {}", path.display()))?;
    }
    if let Some(mode) = mode {
        fs::set_permissions(&pinned, fs::Permissions::from_mode(mode))
            .with_context(|| format!("changing mode of {}", path.display()))?;
    }
    Ok(())
}

/// Elsewhere there is no O_PATH, so the object is opened for reading. O_NONBLOCK keeps
/// a FIFO swapped into place from hanging the run.
#[cfg(not(target_os = "linux"))]
fn set_metadata(path: &Path, uid: Option<u32>, gid: Option<u32>, mode: Option<u32>) -> Result<()> {
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    if uid.is_some() || gid.is_some() {
        fchown(&handle, uid, gid)
            .with_context(|| format!("changing owner of {}", path.display()))?;
    }
    if let Some(mode) = mode {
        handle
            .set_permissions(fs::Permissions::from_mode(mode))
            .with_context(|| format!("changing mode of {}", path.display()))?;
    }
    Ok(())
}

/// Carry ACLs, SELinux labels and other extended attributes over to a replacement.
/// File capabilities are dropped, as they would be by writing to the file in place.
fn copy_xattrs(from: &Path, to: &fs::File) -> Result<()> {
    let from_file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(from)?;
    let names = match from_file.list_xattr() {
        Ok(names) => names,
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => return Ok(()),
        Err(e) => return Err(e).context("listing extended attributes"),
    };
    for name in names {
        // macOS adds its own provenance attribute to files and does not let programs set it.
        if name == "security.capability" || name == "com.apple.provenance" {
            continue;
        }
        let Some(value) = from_file.get_xattr(&name)? else {
            continue;
        };
        // Rewriting an identical label can need privileges that reading it does not.
        if to.get_xattr(&name).ok().flatten().as_ref() != Some(&value) {
            to.set_xattr(&name, &value)
                .with_context(|| format!("preserving attribute {name:?}"))?;
        }
    }
    Ok(())
}

/// Give a newly created path the label the SELinux policy wants for it.
fn label_new(path: &Path) -> Result<()> {
    if !Path::new("/sys/fs/selinux/enforce").exists() || !Path::new("/sbin/restorecon").exists() {
        return Ok(());
    }
    command::run_ok(Command::new("/sbin/restorecon").arg(path), COMMAND_TIMEOUT).map(|_| ())
}

/// The same for a folder that was moved into place, and everything in it.
pub(super) fn label_tree(path: &Path) -> Result<()> {
    if !Path::new("/sys/fs/selinux/enforce").exists() || !Path::new("/sbin/restorecon").exists() {
        return Ok(());
    }
    let mut command = Command::new("/sbin/restorecon");
    command::run_ok(command.arg("-R").arg(path), COMMAND_TIMEOUT).map(|_| ())
}

impl File {
    /// For other resources: nothing at `path`.
    pub(super) fn absent(path: PathBuf) -> Self {
        Self {
            path,
            ensure: Ensure::Absent,
            ..Self::default()
        }
    }

    /// For other resources: check it, and make its changes if there are any.
    pub(super) fn converge(&self, ctx: &Context) -> Result<()> {
        let changes = self.check(ctx)?;
        if !changes.is_empty() {
            self.apply(ctx, &changes)?;
        }
        Ok(())
    }

    /// The declared path without "//", "/./" or a trailing slash. All operations use
    /// this: "link/" would otherwise be followed as a directory.
    fn clean(&self) -> PathBuf {
        clean(&self.path)
    }

    fn mode_bits(&self) -> Result<Option<u32>> {
        let Some(mode) = &self.mode else {
            return Ok(None);
        };
        let mode = parse_mode(mode)?;
        // Whoever may read a directory being copied may enter it, as in Puppet.
        let enter = if self.copies_folder() {
            (mode & 0o444) >> 2
        } else {
            0
        };
        Ok(Some(mode | enter))
    }

    /// Whether this copies a whole folder.
    fn copies_folder(&self) -> bool {
        self.ensure == Ensure::Directory && self.source.is_some()
    }

    fn desired_content(&self, ctx: &Context) -> Result<Option<Vec<u8>>> {
        if self.bytes.is_some() {
            return Ok(self.bytes.clone());
        }
        if let Some(content) = &self.content {
            return Ok(Some(content.clone().into_bytes()));
        }
        let Some(source) = &self.source else {
            return Ok(None);
        };
        let path = ctx.base_dir.join(source);
        if path.extension().is_some_and(|e| e == ENCRYPTED_EXTENSION) {
            return Ok(Some(ctx.secrets.file(&path)?));
        }
        if path.is_dir() {
            bail!(
                "source {} is a folder; copy it with ensure = \"directory\"",
                path.display()
            );
        }
        let bytes =
            fs::read(&path).with_context(|| format!("reading source {}", path.display()))?;
        Ok(Some(bytes))
    }

    fn has_content(&self) -> bool {
        self.content.is_some() || self.source.is_some() || self.bytes.is_some()
    }

    fn check_parent(&self, ctx: &Context, place: &Place) -> Result<()> {
        if !self.nested && !ctx.may_be_supplied() {
            place.parent()?;
        }
        Ok(())
    }

    fn check_ownership(
        &self,
        ctx: &Context,
        meta: Option<&fs::Metadata>,
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        if let Some(owner) = &self.owner {
            let current = meta.map(|m| m.uid());
            match uid_of(owner)? {
                Some(uid) if current == Some(uid) => {}
                None if !ctx.may_be_supplied() => bail!("user {owner:?} does not exist"),
                _ => changes.push(Change::new("owner", current.map(user_name), owner.as_str())),
            }
        }
        if let Some(group) = &self.group {
            let current = meta.map(|m| m.gid());
            match gid_of(group)? {
                Some(gid) if current == Some(gid) => {}
                None if !ctx.may_be_supplied() => bail!("group {group:?} does not exist"),
                _ => changes.push(Change::new(
                    "group",
                    current.map(group_name),
                    group.as_str(),
                )),
            }
        }
        Ok(())
    }

    fn wanted_ids(&self) -> Result<(Option<u32>, Option<u32>)> {
        let uid = match &self.owner {
            Some(o) => Some(uid_of(o)?.with_context(|| format!("user {o:?} does not exist"))?),
            None => None,
        };
        let gid = match &self.group {
            Some(g) => Some(gid_of(g)?.with_context(|| format!("group {g:?} does not exist"))?),
            None => None,
        };
        Ok((uid, gid))
    }

    fn check_absent(
        &self,
        ctx: &Context,
        place: &Place,
        meta: Option<fs::Metadata>,
    ) -> Result<Vec<Change>> {
        let Some(meta) = meta else {
            return Ok(vec![]);
        };
        if meta.is_dir() && fs::read_dir(place.path()?)?.next().is_some() && !ctx.may_be_supplied()
        {
            bail!("directory {} is not empty", place.declared().display());
        }
        Ok(vec![Change::new("ensure", kind_of(&meta), "absent")])
    }

    fn check_link(
        &self,
        ctx: &Context,
        place: &Place,
        meta: Option<fs::Metadata>,
    ) -> Result<Vec<Change>> {
        let path = place.declared();
        let target = self.target.as_deref().context("link needs a target")?;
        let mut changes = vec![];
        match &meta {
            None => {
                self.check_parent(ctx, place)?;
                changes.push(Change::new("ensure", "absent", "link"));
                changes.push(Change::new("target", Value::Null, target));
            }
            Some(m) if m.is_symlink() => {
                let current = fs::read_link(place.path()?)?;
                if current != Path::new(target) {
                    changes.push(Change::new("target", json!(current), target));
                }
            }
            Some(m) => bail!(
                "{} exists as {}, not link; remove it first with ensure = \"absent\"",
                path.display(),
                kind_of(m)
            ),
        }
        self.check_ownership(ctx, meta.as_ref(), &mut changes)?;
        Ok(changes)
    }

    fn check_content(
        &self,
        ctx: &Context,
        place: &Place,
        meta: Option<&fs::Metadata>,
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        if self.ensure != Ensure::Present || !self.has_content() {
            return Ok(());
        }
        if meta.is_some() && self.replace == Some(false) {
            return Ok(());
        }
        let path = place.declared();
        let current = match meta {
            Some(_) => Some(fs::read(place.path()?)?),
            None => None,
        };
        let hash = |bytes: &[u8]| {
            if self.sensitive {
                SENSITIVE.to_string()
            } else {
                sha256_hex(bytes)
            }
        };
        let desired = match self.desired_content(ctx) {
            Ok(desired) => desired.unwrap_or_default(),
            // An earlier step may create the source.
            Err(_) if ctx.may_be_supplied() => {
                let old = current.as_deref().map(hash);
                changes.push(Change::new("content", old, Value::Null));
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if current.as_deref() != Some(desired.as_slice()) {
            // A link is refused later, and may lead to something private.
            let is_link = place.lstat()?.is_some_and(|m| m.is_symlink());
            if ctx.diff && !self.sensitive && !is_link {
                print_diff(path, current.as_deref().unwrap_or_default(), &desired);
            }
            // Hashes only: content may hold secrets and reports leave the host.
            changes.push(Change::new(
                "content",
                current.as_deref().map(hash),
                hash(&desired),
            ));
        }
        Ok(())
    }

    fn run_validate(&self, validate: &str, candidate: &Path) -> Result<()> {
        // The path is passed as $1 so that spaces in it need no quoting.
        let script = validate.replace("%s", "\"$1\"");
        let output = command::run(
            Command::new("/bin/sh")
                .args(["-c", &script, "validate"])
                .arg(candidate),
            COMMAND_TIMEOUT,
        )?;
        if !output.status.success() {
            let detail = if self.sensitive {
                "(output hidden)".to_string()
            } else {
                output.explain()
            };
            let detail = match detail.is_empty() {
                true => String::new(),
                false => format!(": {detail}"),
            };
            bail!("validation failed ({}){detail}", output.status);
        }
        Ok(())
    }

    /// Write beside the target and rename, so readers never see a partial file. `new_mode`
    /// is for a file that does not exist yet, if no mode was declared.
    pub(super) fn replace_content(
        &self,
        place: &Place,
        meta: Option<&fs::Metadata>,
        content: &[u8],
        new_mode: u32,
    ) -> Result<()> {
        let (path, at) = (place.declared(), &place.path()?);
        let (uid, gid) = self.wanted_ids()?;
        let dir = path.parent().context("path has no parent directory")?;
        let mut tmp = tempfile::NamedTempFile::new_in(place.parent()?)
            .with_context(|| format!("creating a file in {}", dir.display()))?;
        tmp.write_all(content)?;

        // Unspecified metadata is carried over from the file being replaced, except
        // that setuid and setgid do not survive a change of owner or group.
        let uid = uid.or_else(|| meta.map(|m| m.uid()));
        let gid = gid.or_else(|| meta.map(|m| m.gid()));
        let mode = self.mode_bits()?.unwrap_or_else(|| match meta {
            Some(m) if uid != Some(m.uid()) || gid != Some(m.gid()) => m.mode() & 0o1777,
            Some(m) => m.mode() & 0o7777,
            None => new_mode,
        });
        // Through the descriptor, and chown first because it clears setuid.
        let file = tmp.as_file();
        fchown(file, uid, gid)?;
        if meta.is_some() {
            copy_xattrs(at, file)?;
        }
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        let written = file.metadata()?.ino();
        // Close the writable descriptor so that validators may execute the file.
        let candidate = tmp.into_temp_path();
        if let Some(validate) = &self.validate {
            // The path to work with means nothing to another program.
            let name = candidate.file_name().context("no file name")?;
            self.run_validate(validate, &dir.join(name))?;
        }
        if let Err(e) = candidate.persist(at) {
            if e.error.raw_os_error() == Some(nix::libc::EBUSY) {
                bail!("{} is a mount point and cannot be replaced", path.display());
            }
            return Err(e.error).with_context(|| format!("replacing {}", path.display()));
        }
        // Someone who owns the directory can swap the temporary file before the rename.
        if fs::symlink_metadata(at)?.ino() != written {
            bail!("{} was tampered with while being written", path.display());
        }
        if meta.is_none() {
            label_new(path)?;
        }
        Ok(())
    }

    fn apply_link(
        &self,
        place: &Place,
        meta: Option<&fs::Metadata>,
        changes: &[Change],
    ) -> Result<()> {
        let (path, at) = (place.declared(), &place.path()?);
        let target = self.target.as_deref().context("link needs a target")?;
        let (uid, gid) = self.wanted_ids()?;
        let retarget = changes.iter().any(|c| c.property == "target");
        if retarget {
            // A new link renamed into place replaces the old one atomically.
            let dir = path.parent().context("path has no parent directory")?;
            let staging = place
                .parent()?
                .join(format!(".caravel-{}", uuid::Uuid::new_v4()));
            symlink(target, &staging)
                .with_context(|| format!("creating a link in {}", dir.display()))?;
            let result = lchown(&staging, uid, gid).and_then(|()| fs::rename(&staging, at));
            if result.is_err() {
                let _ = fs::remove_file(&staging);
            }
            result.with_context(|| format!("linking {}", path.display()))?;
            if meta.is_none() {
                label_new(path)?;
            }
        } else {
            lchown(at, uid, gid)
                .with_context(|| format!("changing owner of {}", path.display()))?;
        }
        Ok(())
    }

    /// Make the changes to the path itself.
    fn apply_one(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
        let place = &Place::find(&self.clean())?;
        let (path, at) = (place.declared(), &place.path()?);
        let meta = place.lstat()?;

        if self.ensure == Ensure::Absent {
            if meta.is_some_and(|m| m.is_dir()) {
                fs::remove_dir(at)
                    .with_context(|| format!("removing directory {}", path.display()))?;
            } else {
                fs::remove_file(at).with_context(|| format!("removing {}", path.display()))?;
            }
            return Ok(());
        }
        if self.ensure == Ensure::Link {
            self.apply_link(place, meta.as_ref(), changes)?;
            return Ok(());
        }
        if meta.as_ref().is_some_and(|m| m.is_symlink()) {
            bail!("{} became a symlink", path.display());
        }

        let rewrite = changes.iter().any(|c| c.property == "content")
            || (meta.is_none() && self.ensure == Ensure::Present);
        if rewrite {
            let content = self.desired_content(ctx)?.unwrap_or_default();
            let new_mode = if ctx.secret { 0o600 } else { 0o644 };
            self.replace_content(place, meta.as_ref(), &content, new_mode)?;
            return Ok(());
        }

        let (uid, gid) = self.wanted_ids()?;
        let declared = self.mode_bits()?;
        let created = meta.is_none();
        if created {
            fs::create_dir(at).with_context(|| format!("creating directory {}", path.display()))?;
        }
        let mode = if created {
            // Keep the setgid bit inherited from the parent unless a mode was given.
            Some(match declared {
                Some(mode) => mode,
                None => 0o755 | (fs::symlink_metadata(at)?.mode() & 0o2000),
            })
        } else {
            // Reapply the existing mode, which chown may have stripped.
            changes
                .iter()
                .find(|c| c.property == "mode")
                .and_then(|c| c.new.as_str())
                .and_then(|m| u32::from_str_radix(m, 8).ok())
                .or(declared)
                .or_else(|| meta.as_ref().map(|m| m.mode() & 0o7777))
        };
        set_metadata(at, uid, gid, mode)
            .with_context(|| format!("setting permissions of {}", path.display()))?;
        if created {
            label_new(path)?;
        }
        Ok(())
    }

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
                nested: true,
                ..File::default()
            };
            if kind.is_symlink() {
                let target = fs::read_link(&from)
                    .with_context(|| format!("reading the link {}", from.display()))?;
                file.ensure = Ensure::Link;
                file.target = Some(target.to_string_lossy().into_owned());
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
                file.source = Some(from);
                found.push((item, file));
            } else {
                bail!("{} is not a file, directory or link", from.display());
            }
        }
        Ok(())
    }

    fn check_folder(&self, ctx: &Context, changes: &mut Vec<Change>) -> Result<()> {
        let folder = match self.folder(ctx) {
            Ok(folder) => folder,
            // An earlier step may create the source.
            Err(_) if ctx.may_be_supplied() => {
                changes.push(Change::new("content", Value::Null, Value::Null));
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        for (item, file) in &folder {
            changes.extend(file.check(ctx)?.into_iter().map(|c| c.of(item)));
        }
        for (item, _, meta) in self.extras(&folder)? {
            changes.push(Change::new("ensure", kind_of(&meta), "absent").of(&item));
        }
        Ok(())
    }

    fn apply_folder(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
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
        for (item, path, meta) in self.extras(&folder)? {
            // Only what was reported.
            if of(&item).is_empty() {
                continue;
            }
            let place = Place::find(&path)?;
            let at = place.path()?;
            let removed = if meta.is_dir() {
                refuse_mounts(&at, &path, meta.dev())?;
                fs::remove_dir_all(&at)
            } else {
                fs::remove_file(&at)
            };
            removed.with_context(|| format!("removing {}", path.display()))?;
        }
        Ok(())
    }

    /// What `purge` deletes: name in the report, path and metadata.
    fn extras(&self, folder: &[(String, File)]) -> Result<Vec<(String, PathBuf, fs::Metadata)>> {
        let mut extras = vec![];
        if !self.purge {
            return Ok(extras);
        }
        let root = self.clean();
        let wanted: HashSet<&Path> = folder.iter().map(|(_, f)| f.path.as_path()).collect();
        let below = (folder.iter())
            .filter(|(_, f)| f.ensure == Ensure::Directory)
            .map(|(_, f)| &f.path);
        for dir in std::iter::once(&root).chain(below) {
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

pub(super) fn check_validate(validate: Option<&str>) -> Result<()> {
    if validate.is_some_and(|v| !v.contains("%s")) {
        bail!("validate must contain %s, the path of the file to check");
    }
    Ok(())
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

/// Fail if something is mounted in a directory about to be deleted, as deleting would
/// empty that too. `at` is the path to work with and `shown` the one to name.
pub(super) fn refuse_mounts(at: &Path, shown: &Path, device: u64) -> Result<()> {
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

fn user_name(uid: u32) -> String {
    match User::from_uid(Uid::from_raw(uid)) {
        Ok(Some(user)) => user.name,
        _ => uid.to_string(),
    }
}

fn group_name(gid: u32) -> String {
    match Group::from_gid(Gid::from_raw(gid)) {
        Ok(Some(group)) => group.name,
        _ => gid.to_string(),
    }
}

fn uid_of(name: &str) -> Result<Option<u32>> {
    Ok(find_user(name)?.map(|u| u.uid.as_raw()))
}

fn gid_of(name: &str) -> Result<Option<u32>> {
    Ok(find_group(name)?.map(|g| g.gid.as_raw()))
}

fn kind_of(meta: &fs::Metadata) -> &'static str {
    if meta.is_dir() {
        "directory"
    } else if meta.file_type().is_symlink() {
        "link"
    } else if meta.is_file() {
        "present"
    } else {
        "special"
    }
}

fn mode_string(mode: u32) -> String {
    format!("{:04o}", mode & 0o7777)
}

impl Resource for File {
    const TYPE: &'static str = "File";
    type Handle = FileHandle;
    fn name(&self) -> String {
        self.clean().display().to_string()
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        if self.content.is_some() && self.source.is_some() {
            bail!("set only one of content, source and template");
        }
        if self.vars.is_some() {
            bail!("vars is only used with template");
        }
        if self.purge && !self.copies_folder() {
            bail!("purge needs ensure = \"directory\" and a source folder");
        }
        if self.purge && self.clean() == Path::new("/") {
            bail!("purge would delete the whole system");
        }
        let has_content =
            self.content.is_some() || (self.source.is_some() && !self.copies_folder());
        if self.ensure != Ensure::Present
            && (has_content || self.validate.is_some() || self.replace.is_some())
        {
            bail!(
                "content, template, validate and replace are only valid with \
                 ensure = \"present\", and source also with \"directory\""
            );
        }
        if !has_content && (self.validate.is_some() || self.replace.is_some()) {
            bail!("validate and replace need content or source");
        }
        check_validate(self.validate.as_deref())?;
        if (self.ensure == Ensure::Link) != self.target.is_some() {
            bail!("ensure = \"link\" and target go together");
        }
        if self.target.as_deref() == Some("") {
            bail!("target must not be empty");
        }
        if self.ensure == Ensure::Absent
            && (self.owner.is_some() || self.group.is_some() || self.mode.is_some())
        {
            bail!("owner, group and mode are not valid with ensure = \"absent\"");
        }
        if self.ensure == Ensure::Link && self.mode.is_some() {
            bail!("a link has no mode");
        }
        self.mode_bits()?;
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let place = &Place::find(&self.clean())?;
        let path = place.declared();
        let mut meta = place.lstat()?;

        match self.ensure {
            Ensure::Absent => return self.check_absent(ctx, place, meta),
            Ensure::Link => return self.check_link(ctx, place, meta),
            Ensure::Present | Ensure::Directory => {}
        }

        // A symlink that resolves to the wanted type satisfies the declaration, but we
        // never write through one.
        let is_link = meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        if is_link && self.nested {
            bail!("{} is a symlink; remove it first", path.display());
        }
        if is_link {
            meta =
                Some(fs::metadata(place.path()?).with_context(|| {
                    format!("{} is a symlink to a missing target", path.display())
                })?);
        }

        let wanted = if self.ensure == Ensure::Directory {
            "directory"
        } else {
            "present"
        };
        let mut changes = vec![];
        match &meta {
            None => {
                self.check_parent(ctx, place)?;
                changes.push(Change::new("ensure", "absent", wanted));
            }
            Some(m) if kind_of(m) != wanted => bail!(
                "{} exists as {}, not {wanted}; remove it first with ensure = \"absent\"",
                path.display(),
                kind_of(m)
            ),
            Some(_) => {}
        }

        self.check_content(ctx, place, meta.as_ref(), &mut changes)?;
        self.check_ownership(ctx, meta.as_ref(), &mut changes)?;

        if let Some(mode) = self.mode_bits()? {
            let current = meta.as_ref().map(|m| m.mode() & 0o7777);
            if current != Some(mode) {
                changes.push(Change::new(
                    "mode",
                    current.map(mode_string),
                    mode_string(mode),
                ));
            }
        } else if let Some(m) = meta.as_ref().filter(|m| m.is_file()) {
            // A new owner must not inherit the old owner's setuid or setgid bit.
            let reowned = changes
                .iter()
                .any(|c| matches!(&*c.property, "owner" | "group"));
            let current = m.mode() & 0o7777;
            if reowned && current & 0o6000 != 0 {
                changes.push(Change::new(
                    "mode",
                    mode_string(current),
                    mode_string(current & !0o6000),
                ));
            }
        }

        if is_link && !changes.is_empty() {
            bail!(
                "{} is a symlink; declare its target instead",
                path.display()
            );
        }
        if self.copies_folder() {
            self.check_folder(ctx, &mut changes)?;
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<State> {
        let (inside, own): (Vec<_>, Vec<_>) =
            changes.iter().cloned().partition(|c| c.item.is_some());
        if !own.is_empty() {
            self.apply_one(ctx, &own)?;
        }
        if self.copies_folder() {
            self.apply_folder(ctx, &inside)?;
        }
        Ok(State::new())
    }

    fn purges(&self, ctx: &Context) -> Option<(PathBuf, PathBuf)> {
        let source = self.source.as_ref().filter(|_| self.purge)?;
        Some((self.clean(), ctx.base_dir.join(source)))
    }

    fn state(&self) -> Result<State> {
        let place = Place::find(&self.clean())?;
        let mut state = State::new();
        state.insert("path".into(), json!(place.declared()));
        let Some(mut meta) = place.lstat()? else {
            state.insert("ensure".into(), json!("absent"));
            return Ok(state);
        };
        let path = place.path()?;
        if meta.file_type().is_symlink() {
            state.insert("target".into(), json!(fs::read_link(&path)?));
            if self.ensure != Ensure::Link
                && let Ok(target) = fs::metadata(&path)
            {
                meta = target;
            }
        }
        state.insert("ensure".into(), json!(kind_of(&meta)));
        state.insert("owner".into(), json!(user_name(meta.uid())));
        state.insert("group".into(), json!(group_name(meta.gid())));
        state.insert("mode".into(), json!(mode_string(meta.mode())));
        if meta.is_file() {
            state.insert("size".into(), json!(meta.len()));
            if meta.len() <= MAX_CONTENT {
                // Unreadable or binary files simply have no `content`.
                if let Ok(bytes) = fs::read(&path) {
                    state.insert("sha256".into(), Value::String(sha256_hex(&bytes)));
                    if let Ok(text) = String::from_utf8(bytes) {
                        state.insert("content".into(), Value::String(text));
                    }
                }
            }
        }
        Ok(state)
    }
}

pub(super) fn print_diff(path: &Path, old: &[u8], new: &[u8]) {
    let (Ok(old), Ok(new)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
        say!("binary content of {} differs", path.display());
        return;
    };
    let name = path.display().to_string();
    let diff = similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .header(&name, &name)
        .to_string();
    for (number, line) in diff.lines().enumerate() {
        let colour = match line.chars().next() {
            _ if number < 2 => Some(Colour::Bold),
            Some('@') => Some(Colour::Cyan),
            Some('-') => Some(Colour::Red),
            Some('+') => Some(Colour::Green),
            _ => None,
        };
        match colour {
            Some(colour) => say!("{}", output::paint(Stream::Out, colour, line)),
            None => say!("{line}"),
        }
    }
}
