use std::borrow::Cow;
use std::fs;
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(target_os = "linux")]
use std::os::unix::fs::chown;
#[cfg(not(target_os = "linux"))]
use std::os::unix::fs::fchown;
use std::os::unix::fs::{
    DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, lchown, symlink,
};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_devkit::file::{self, Advice, Replacement, group_name, has_selinux, kept_mode};
pub(super) use caravel_devkit::file::{NEW_FILE, check_validate, label, mode_string, user_name};
use caravel_protocol::download::{self, is_address, sha256_from};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    Owner, SENSITIVE, check_path, clean, ids, parse_mode, refuse_system, refuse_system_at,
    sha256_hex,
};
use super::purge::{Source, Stays};
use super::{Asked, Context, Resource, Sensitive};
use crate::history::How;
use crate::output;
use crate::place::Place;
use crate::report::Change;
use crate::secrets::ENCRYPTED_EXTENSION;

mod fetch;
mod folder;
use folder::check_deletable;
pub(super) use folder::refuse_mounts;

/// Larger files are compared by their hash, and have no diff.
const MAX_CONTENT: u64 = 1024 * 1024;
/// The most that `content` of a handle holds.
const MAX_READ: u64 = 16 * 1024 * 1024;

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
/// Parent directories are not created: declare them first. `"absent"` removes a
/// directory only if it is empty, and a file, directory or link does not take the place of one of the other two. With
/// `force = true`, a directory is removed with everything in it, and whatever else is at the path is replaced. Content is never
/// written to the target of a symlink: declare the target itself. Changing the owner or group
/// clears setuid and setgid unless `mode` sets them. A new owner also takes away the right to
/// write from the group and others, and any ACL, as the old owner may have given those.
///
/// Symlinks among the directories of `path` are followed only if no other user could have
/// made them, so `/var/run` works but a link in someone's home directory is an error.
///
/// With `ensure = "directory"` and a `source` folder, the folder is copied with all its
/// files, directories and links. `owner`, `group` and `mode` apply to all of it. Without a
/// `mode`, new files get `0644`, or `0755` if they can be executed in the source. If a file becomes
/// executable in the source later, the copy becomes executable as well, but Caravel never removes that permission again. Other files in the directory are left alone unless `purge` is set.
///
/// With `purge = true`, everything in the directory is deleted that is neither in `source` nor in `keep`. Declaring a file that
/// a purge would delete is an error, whichever resource it belongs to, until you add the file to one of the two. An entry of `keep`
/// that is a link only keeps the link, and not what it leads to. If that is in the same directory and would be deleted, it is an
/// error too.
///
/// With an address as `source`, the file is downloaded, and replaced only once the download is
/// complete. Set `sha256` to be sure of what you get. Check mode does not download, so
/// `--diff` shows nothing for it there. The address is in the output and reports, without a
/// password before the `@`, but with everything after a `?`, such as a token.
///
/// ```lua
/// caravel.core.File{
///   path     = "/etc/sudoers.d/ops",
///   content  = "%ops ALL=(ALL) ALL\n",
///   mode     = "0440",
///   validate = "visudo -cf %s",
/// }
/// ```
///
/// ```lua
/// caravel.core.File{
///   path   = "/usr/local/bin/jq",
///   source = "https://github.com/jqlang/jq/releases/download/jq-1.7.1/jq-linux-amd64",
///   sha256 = "5942c9b0934e510ee61eb3e30273f1b3fe2590df93933a93d7c58b81d19c8ff5",
///   mode   = "0755",
/// }
/// ```
///
/// A directory that only has what is in the project, and one file that is declared on its own:
///
/// ```lua
/// local myhost = caravel.core.File{
///   path     = "/etc/nginx/conf.d/myhost.conf",
///   template = "templates/myhost.conf.tmpl",
/// }
///
/// caravel.core.File{
///   path   = "/etc/nginx/conf.d",
///   ensure = "directory",
///   source = "files/nginx/conf.d",
///   purge  = true,
///   keep   = { myhost.path, "extra_confs/my2host.conf" },
/// }
/// ```
///
/// A directory that should be empty, such as the one with the messages that Ubuntu shows after a login:
///
/// ```lua
/// caravel.core.File{
///   path   = "/etc/update-motd.d",
///   ensure = "directory",
///   purge  = true,
///   keep   = {},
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
    /// a folder to copy with everything in it. Otherwise it can also be an `https://` address,
    /// or an `http://` one with `sha256`.
    pub source: Option<PathBuf>,
    /// SHA-256 of the file at the address in `source`. Anything else is refused, and nothing is
    /// downloaded while the file has this content. For a new version, change it along with
    /// `source`. Without it, Caravel trusts what the server sends, and downloads again only when
    /// `source` changes or someone edited the file. So an address that always has the latest
    /// version is downloaded once.
    pub sha256: Option<String>,
    // The engine turns `template` and `vars` into `content` before this is read, as only it
    // can run Lua: see `render_template` in `src/engine/params.rs`.
    /// Template to build the content from, such as `"templates/app.conf.tmpl"`.
    pub template: Option<String>,
    /// Values the template can use, by name.
    #[schemars(extend("x-luau" = "{ [string]: any }", "x-type" = "table"))]
    pub vars: Option<serde_json::Value>,
    /// Name of a user, or a number such as `1000`, which need not belong to a user of this system.
    pub owner: Option<Owner>,
    /// Name of a group, or a number.
    pub group: Option<Owner>,
    /// Octal string such as `"0644"`. New files default to `"0644"` and directories to
    /// `"0755"`, and an existing file keeps its mode. Without `mode`, there is a warning if the
    /// file holds a decrypted secret and every user can read it. When copying a folder this is
    /// the mode of the files; directories can also be entered by whoever can read them, so
    /// `"0640"` gives them `"0750"`.
    pub mode: Option<String>,
    /// Where a link points. Required with `ensure = "link"`.
    pub target: Option<String>,
    /// Command that must succeed before new content is put in place. `%s` is the file
    /// to check; do not quote it. It gets the same environment as an `Exec`. It fails if the command
    /// changes that file. Not run in check mode. Whoever owns the folder can replace the file between the
    /// check and the change, as they can at any other time.
    pub validate: Option<String>,
    #[serde(default)]
    pub sensitive: Sensitive,
    /// `false` writes the content only when the file does not exist.
    pub replace: Option<bool>,
    /// Delete whatever is in the directory but neither in `source` nor in `keep`. At least one of them is needed: with
    /// neither, it is an error, so that a `source` that somebody forgot does not delete everything. Not for a directory that
    /// holds the system, such as `/etc`, or a link that leads to one.
    #[serde(default)]
    pub purge: bool,
    /// A list of paths that `purge` leaves alone. Each is absolute, or relative to `path`, the directory itself, and
    /// not to the project as for `source` and `template`. If one is a directory, everything in it stays as well. It may
    /// be declared elsewhere, belong to a package or another program, or not exist yet, but it may not be in `source` too.
    /// An empty list, `keep = {}`, empties the directory if there is no `source`.
    /// An entry that is `nil` counts as none, so look at `--check` first if an entry comes from a variable.
    pub keep: Option<Vec<PathBuf>>,
    /// Replace whatever else is at the path, such as a link, or a directory where a file should be. With
    /// `ensure = "absent"`, delete a directory that is not empty. In both cases, everything in the directory is
    /// deleted, and its files are kept in the [history](../guide/history.md) as far as its limits allow. If something
    /// is mounted in the directory, it is an error. Directories that hold the system, such as `/etc` and `/usr`, are never
    /// deleted, but those in them can be. Defaults to `false`.
    #[serde(default)]
    pub force: bool,
    // Other resources also build a `File`, to write files the same way. They call `check` and
    // `apply` but not `validate`, so they must check what comes from the user themselves. The
    // fields below are only for them.
    /// Part of a folder being copied, so its directory is there or about to be.
    #[serde(skip)]
    pub(super) nested: bool,
    /// The new content was made from the old, so a change in between must not be lost.
    #[serde(skip)]
    pub(super) edits: bool,
    /// Whether it can be executed in the folder that it is copied from. Counts if there is no `mode`.
    #[serde(skip)]
    pub(super) executable: bool,
    /// The directory it is in is about to be replaced, so what is there now does not matter.
    #[serde(skip)]
    pub(super) fresh: bool,
    /// Content from another resource, which need not be text.
    #[serde(skip)]
    pub(super) bytes: Option<Vec<u8>>,
}

/// What a `File` declaration returns.
#[derive(Serialize, JsonSchema, Default)]
pub struct FileHandle {
    /// The normalized path.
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
    /// When the content last changed, in seconds since 1970, to compare with `os.time()`.
    modified: Option<i64>,
    /// SHA-256 of the content; files only.
    sha256: Asked<String>,
    /// The content of a text file up to 16 MiB. For any other file it is `nil`, with a warning that says why.
    content: Asked<String>,
    /// The names of what is in it, sorted; folders only.
    files: Asked<Vec<String>>,
    /// Where a symbolic link points.
    target: Option<String>,
}

/// Warn of a decrypted secret in a file that every user can read, if no mode is declared. That may be
/// what a service needs, so it is no error, and the mode is what it is for any other file.
pub(super) fn warn_if_exposed(ctx: &Context, path: &Path, mode: u32, advice: Advice) {
    if let Some(warning) = caravel_devkit::file::exposed(path, mode, advice) {
        ctx.warn(warning);
    }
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
    let meta = handle.metadata()?;
    if meta.file_type().is_symlink() {
        bail!("{} became a symlink", path.display());
    }
    let pinned = format!("/proc/self/fd/{}", handle.as_raw_fd());
    if uid.is_some() || gid.is_some() {
        chown(&pinned, uid, gid)
            .with_context(|| format!("changing owner of {}", path.display()))?;
    }
    if uid.is_some_and(|uid| uid != meta.uid()) {
        for name in file::ACLS {
            // An error means that there is none, or that there cannot be.
            let _ = xattr::remove_deref(&pinned, name);
        }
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

/// Give a new link the SELinux label of the one it replaces, such as `/etc/localtime`, which has a type
/// of its own.
fn keep_label(old: &Path, new: &Path) -> std::io::Result<()> {
    const LABEL: &str = "security.selinux";
    match has_selinux().then(|| xattr::get(old, LABEL)).transpose()? {
        Some(Some(value)) if xattr::get(new, LABEL)?.as_ref() != Some(&value) => {
            xattr::set(new, LABEL, &value)
        }
        _ => Ok(()),
    }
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

    /// For other resources with several files: its changes, marked with its path.
    pub(super) fn check_as_item(&self, ctx: &Context) -> Result<Vec<Change>> {
        let item = self.path.display().to_string();
        let changes = self.check(ctx)?.into_iter();
        Ok(changes.map(|c| c.of(&item)).collect())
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

    /// The `source`, if it is on the web.
    fn address(&self) -> Option<&str> {
        self.source.as_deref()?.to_str().filter(|s| is_address(s))
    }

    fn desired_content(&self, ctx: &Context) -> Result<Option<Cow<'_, [u8]>>> {
        if let Some(bytes) = &self.bytes {
            return Ok(Some(bytes.into()));
        }
        if let Some(content) = &self.content {
            return Ok(Some(content.as_bytes().into()));
        }
        let Some(source) = &self.source else {
            return Ok(None);
        };
        let path = ctx.base_dir.join(source);
        if path.extension().is_some_and(|e| e == ENCRYPTED_EXTENSION) {
            return Ok(Some(ctx.secrets.file(&path)?.into()));
        }
        if path.is_dir() {
            bail!(
                "source {} is a folder; copy it with ensure = \"directory\"",
                path.display()
            );
        }
        let bytes =
            fs::read(&path).with_context(|| format!("reading source {}", path.display()))?;
        Ok(Some(bytes.into()))
    }

    fn has_content(&self) -> bool {
        self.content.is_some() || self.source.is_some() || self.bytes.is_some()
    }

    fn check_parent(&self, ctx: &Context, place: &Place) -> Result<()> {
        if !self.nested {
            ctx.need(place.parent())?;
        }
        Ok(())
    }

    fn check_ownership(
        &self,
        ctx: &Context,
        meta: Option<&fs::Metadata>,
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        let (owner, group) = (self.owner.as_deref(), self.group.as_deref());
        changes.extend(file::check_ownership(ctx, meta, owner, group)?);
        Ok(())
    }

    /// Tell the history what this declaration means for it.
    fn note(&self, ctx: &Context, place: &Place) {
        let folder = self.ensure == Ensure::Directory;
        if folder && !self.copies_folder() {
            return;
        }
        // An existing file is left alone if there is no content, or with `replace = false`.
        let decides = match self.ensure {
            Ensure::Present => self.has_content() && self.replace != Some(false),
            _ => true,
        };
        // A folder is noted as a whole.
        if decides && !(self.nested && self.content.is_none()) {
            ctx.history.manages(place, folder);
        }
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
        if self.force {
            check_deletable(place, &meta)?;
        } else if meta.is_dir()
            && fs::read_dir(place.path()?)?.next().is_some()
            && !ctx.may_be_supplied()
        {
            bail!(
                "directory {} is not empty; with force = true, everything in it is deleted",
                place.declared().display()
            );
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
            Some(m) if self.force && !m.is_symlink() => {
                check_deletable(place, m)?;
                changes.push(Change::new("ensure", kind_of(m), "link"));
                changes.push(Change::new("target", Value::Null, target));
            }
            Some(m) if m.is_symlink() => {
                let at = place.path()?;
                if fs::read_link(&at)? != Path::new(target) {
                    changes.push(Change::new("target", link_target(&at)?, target));
                }
            }
            Some(m) => bail!(
                "{} is {}, not a link; remove it first, or set force = true",
                path.display(),
                described(m)
            ),
        }
        let kept = meta.as_ref().filter(|_| replaced(&changes).is_none());
        self.check_ownership(ctx, kept, &mut changes)?;
        Ok(changes)
    }

    /// Open what is at the path now, following a link only if there was one (`is_link`) when the
    /// check began.
    fn open_current(place: &Place, is_link: bool) -> Result<fs::File> {
        match is_link {
            true => Ok(fs::File::open(place.path()?)?),
            false => place.open(),
        }
    }

    fn check_content(
        &self,
        ctx: &Context,
        place: &Place,
        (meta, is_link): (Option<&fs::Metadata>, bool),
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        if self.ensure != Ensure::Present || !self.has_content() {
            return Ok(());
        }
        if meta.is_some() && self.replace == Some(false) {
            return Ok(());
        }
        if let Some(url) = self.address() {
            return self.check_download(ctx, place, (meta, is_link), url, changes);
        }
        let path = place.declared();
        // Not the content itself, as what is in the way can be of any size.
        let current = match meta {
            Some(_) => {
                let file = Self::open_current(place, is_link)?;
                let hash = sha256_from(file);
                Some(hash.with_context(|| format!("reading {}", path.display()))?)
            }
            None => None,
        };
        let shown = |hash: String| match self.sensitive.is_on() {
            true => SENSITIVE.to_string(),
            false => hash,
        };
        let desired = match self.desired_content(ctx) {
            Ok(desired) => desired.unwrap_or_default(),
            // An earlier step may create the source.
            Err(_) if ctx.may_be_supplied() => {
                changes.push(Change::new("content", current.map(shown), Value::Null));
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let wanted = sha256_hex(&desired);
        if current.as_ref() != Some(&wanted) {
            // A link is refused later, and may lead to something private.
            if ctx.diff && !self.sensitive.is_on() && !is_link {
                self.show_diff(place, meta, &desired)?;
            }
            // Hashes only: content may hold secrets and reports leave the host.
            changes.push(Change::new("content", current.map(shown), shown(wanted)));
        }
        Ok(())
    }

    /// Print how the file changes, unless it is too large for that to be of use.
    fn show_diff(&self, place: &Place, meta: Option<&fs::Metadata>, new: &[u8]) -> Result<()> {
        let mut old = vec![];
        if meta.is_some() {
            place.open()?.take(MAX_CONTENT + 1).read_to_end(&mut old)?;
        }
        let path = place.declared();
        if old.len().max(new.len()) as u64 > MAX_CONTENT {
            say!(
                "not showing the diff of {}, as it is too large",
                path.display()
            );
            return Ok(());
        }
        print_diff(path, meta, self.mode_bits()?, &old, new);
        Ok(())
    }

    /// The declared mode, or what is left of the one that it has once its owner and group change.
    fn check_mode(&self, meta: Option<&fs::Metadata>, changes: &mut Vec<Change>) -> Result<()> {
        if let Some(mode) = self.mode_bits()? {
            let current = meta.map(|m| m.mode() & 0o7777);
            if current != Some(mode) {
                changes.push(Change::new(
                    "mode",
                    current.map(mode_string),
                    mode_string(mode),
                ));
            }
        } else {
            let old = meta.map(|m| m.mode() & 0o7777);
            let changing = |what: &str| changes.iter().any(|c| c.property == what);
            let (new_owner, new_group) = (changing("owner"), changing("group"));
            let mut mode = meta.map_or(NEW_FILE, |meta| kept_mode(meta, new_owner, new_group));
            if self.executable {
                mode |= (mode & 0o444) >> 2;
            }
            if mode != old.unwrap_or(NEW_FILE) {
                changes.push(Change::new("mode", old.map(mode_string), mode_string(mode)));
            }
        }
        Ok(())
    }

    /// Put new content in place.
    pub(super) fn replace_content(
        &self,
        ctx: &Context,
        place: &Place,
        meta: Option<&fs::Metadata>,
        content: impl Read,
    ) -> Result<()> {
        self.put(ctx, place, (meta, self.mode_bits()?), content)
    }

    /// The same with a mode, or the one that the file has.
    fn put(
        &self,
        ctx: &Context,
        place: &Place,
        (meta, mode): (Option<&fs::Metadata>, Option<u32>),
        content: impl Read,
    ) -> Result<()> {
        let (uid, gid) = ids(self.owner.as_ref(), self.group.as_ref())?;
        let new = Replacement {
            uid,
            gid,
            mode,
            validate: self.validate.as_deref(),
            sensitive: self.sensitive.is_on(),
            edits: self.edits,
        };
        new.put(place, meta, content, || {
            ctx.history.keep(place, How::Replaced)
        })
    }

    fn apply_link(
        &self,
        place: &Place,
        meta: Option<&fs::Metadata>,
        changes: &[Change],
    ) -> Result<()> {
        let (path, at) = (place.declared(), &place.path()?);
        let target = self.target.as_deref().context("link needs a target")?;
        let (uid, gid) = ids(self.owner.as_ref(), self.group.as_ref())?;
        let retarget = changes.iter().any(|c| c.property == "target");
        if retarget {
            // A new link renamed into place replaces the old one atomically.
            let dir = path.parent().context("path has no parent directory")?;
            let staging = place
                .parent()?
                .join(format!(".caravel-{}", uuid::Uuid::new_v4()));
            symlink(target, &staging)
                .with_context(|| format!("creating a link in {}", dir.display()))?;
            let result = lchown(&staging, uid, gid)
                .and_then(|()| match meta {
                    Some(_) => keep_label(at, &staging),
                    None => Ok(()),
                })
                .and_then(|()| fs::rename(&staging, at));
            if result.is_err() {
                let _ = fs::remove_file(&staging);
            }
            result.with_context(|| format!("linking {}", path.display()))?;
            if meta.is_none() {
                label(path)?;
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
        let Some(kind) = replaced(changes) else {
            return self.make(ctx, place, changes);
        };
        // It keeps another name until the new one is there, and gets its own back if that fails.
        let (path, at) = (place.declared(), place.path()?);
        let meta = place.lstat()?;
        let meta = meta.filter(|m| kind == kind_of(m));
        let meta = meta.with_context(|| format!("{} is no longer a {kind}", path.display()))?;
        check_deletable(place, &meta)?;
        ctx.history.keep(place, How::Replaced);
        let aside = place.parent()?;
        let aside = aside.join(format!(".caravel-{}", uuid::Uuid::new_v4()));
        fs::rename(&at, &aside).with_context(|| format!("moving {} aside", path.display()))?;
        if let Err(error) = self.make(ctx, place, changes) {
            if let Ok(Some(new)) = place.lstat() {
                let _ = delete(&at, &new);
            }
            fs::rename(&aside, &at)
                .with_context(|| format!("putting {} back after: {error:#}", path.display()))?;
            return Err(error);
        }
        delete(&aside, &meta).with_context(|| format!("deleting the old {}", path.display()))
    }

    fn make(&self, ctx: &Context, place: &Place, changes: &[Change]) -> Result<()> {
        let (path, at) = (place.declared(), &place.path()?);
        let meta = place.lstat()?;

        if self.ensure == Ensure::Absent {
            if let Some(meta) = meta.as_ref().filter(|m| m.is_dir() && self.force) {
                check_deletable(place, meta)?;
                ctx.history.keep(place, How::Deleted);
                delete(at, meta).with_context(|| format!("deleting {}", path.display()))?;
            } else if meta.is_some_and(|m| m.is_dir()) {
                fs::remove_dir(at)
                    .with_context(|| format!("removing directory {}", path.display()))?;
            } else {
                ctx.history.keep(place, How::Deleted);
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
        if rewrite && let Some(url) = self.address() {
            return self.apply_download(ctx, place, meta.as_ref(), url);
        }
        if rewrite {
            let content = self.desired_content(ctx)?.unwrap_or_default();
            let mode = match self.mode_bits()? {
                None if self.executable => new_mode(changes),
                mode => mode,
            };
            return self.put(ctx, place, (meta.as_ref(), mode), &*content);
        }

        let (uid, gid) = ids(self.owner.as_ref(), self.group.as_ref())?;
        let declared = self.mode_bits()?;
        let created = meta.is_none();
        if created {
            // Others may only enter once it has its own mode.
            (fs::DirBuilder::new().mode(0o700).create(at))
                .with_context(|| format!("creating directory {}", path.display()))?;
        }
        let mode = if created {
            // Keep the setgid bit inherited from the parent unless a mode was given.
            Some(match declared {
                Some(mode) => mode,
                None => 0o755 | (fs::symlink_metadata(at)?.mode() & 0o2000),
            })
        } else {
            // Reapply the existing mode, which chown may have stripped.
            new_mode(changes)
                .or(declared)
                .or_else(|| meta.as_ref().map(|m| m.mode() & 0o7777))
        };
        let set = set_metadata(at, uid, gid, mode);
        if set.is_err() && created {
            // Or the next run would leave it as it is now, with a mode that nobody wants.
            let _ = fs::remove_dir(at);
        }
        set.with_context(|| format!("setting permissions of {}", path.display()))?;
        if created {
            label(path)?;
        }
        Ok(())
    }
}

/// What was at the path if something of another kind takes its place.
fn replaced(changes: &[Change]) -> Option<&str> {
    let ensure = changes.iter().find(|c| c.property == "ensure")?;
    let old = ensure.old.as_str()?;
    (old != "absent" && ensure.new != "absent").then_some(old)
}

/// The mode among `changes`.
fn new_mode(changes: &[Change]) -> Option<u32> {
    let mode = changes.iter().find(|c| c.property == "mode")?;
    u32::from_str_radix(mode.new.as_str()?, 8).ok()
}

/// Delete a file, or a directory with everything in it.
fn delete(at: &Path, meta: &fs::Metadata) -> std::io::Result<()> {
    match meta.is_dir() {
        true => fs::remove_dir_all(at),
        false => fs::remove_file(at),
    }
}

/// Where a link points, for people. A user can make one to a name that is not UTF-8.
fn link_target(at: &Path) -> Result<String> {
    Ok(fs::read_link(at)?.to_string_lossy().into_owned())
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

/// The same in words.
fn described(meta: &fs::Metadata) -> &'static str {
    match kind_of(meta) {
        "directory" => "a directory",
        "link" => "a link",
        "present" => "a file",
        _ => "a pipe, socket or device",
    }
}

impl Resource for File {
    const TYPE: &'static str = "File";
    const NAMED_BY: &'static [&'static str] = &["path"];
    fn get_with() -> Option<Value> {
        Some(json!({}))
    }
    type Handle = FileHandle;
    fn name(&self) -> String {
        self.clean().display().to_string()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            _ => vec![self.clean()],
        }
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        if self.content.is_some() && self.source.is_some() {
            bail!("set only one of content, source and template");
        }
        if self.vars.is_some() {
            bail!("vars is only used with template");
        }
        if self.purge && self.ensure != Ensure::Directory {
            bail!("purge needs ensure = \"directory\"");
        }
        if self.purge && self.source.is_none() && self.keep.is_none() {
            bail!(
                "purge needs a source folder, or keep with what should stay in the directory; keep = {{}} empties it"
            );
        }
        if self.keep.is_some() && !self.purge {
            bail!("keep needs purge = true, as nothing is deleted without it");
        }
        self.entries_of_keep()?;
        if self.source.as_deref() == Some(Path::new("")) {
            bail!("source must not be empty");
        }
        if self.purge || self.force || self.ensure == Ensure::Absent {
            refuse_system(&self.clean())?;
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
        if let Some(url) = self.address() {
            if self.ensure == Ensure::Directory {
                bail!("an address is a single file; use Archive to unpack one into a directory");
            }
            download::check_address(url, self.sha256.as_deref())?;
            if Path::new(url)
                .extension()
                .is_some_and(|e| e == ENCRYPTED_EXTENSION)
            {
                bail!("only a file in the project can be decrypted; put the .age file there");
            }
        } else if self.sha256.is_some() {
            bail!("sha256 is only used with an address as source");
        }
        download::check_sha256(self.sha256.as_deref())?;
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
        let place = &match self.fresh {
            true => Place::missing(&self.clean()),
            false => Place::find(&self.clean())?,
        };
        let path = place.declared();
        let mut meta = place.lstat()?;
        self.note(ctx, place);
        if !self.nested && self.ensure != Ensure::Absent {
            ctx.files.claim(place)?;
        }

        match self.ensure {
            Ensure::Absent => return self.check_absent(ctx, place, meta),
            Ensure::Link => return self.check_link(ctx, place, meta),
            Ensure::Present | Ensure::Directory => {}
        }

        // A symlink that resolves to the wanted type satisfies the declaration, but we
        // never write through one.
        let is_link = meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        let is_link = is_link && !self.force;
        if is_link && self.nested {
            bail!(
                "{} is a symlink; remove it first, or set force = true",
                path.display()
            );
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
            Some(m) if self.force && kind_of(m) != wanted => {
                check_deletable(place, m)?;
                changes.push(Change::new("ensure", kind_of(m), wanted));
                meta = None;
            }
            Some(m) if kind_of(m) != wanted => bail!(
                "{} is {}, not a {}; remove it first, or set force = true",
                path.display(),
                described(m),
                if wanted == "present" { "file" } else { wanted }
            ),
            Some(_) => {}
        }

        self.check_content(ctx, place, (meta.as_ref(), is_link), &mut changes)?;
        self.check_ownership(ctx, meta.as_ref(), &mut changes)?;

        self.check_mode(meta.as_ref(), &mut changes)?;
        // A file that exists, and that `replace` protects, does not get the secret.
        let writes = self.has_content() && (meta.is_none() || self.replace != Some(false));
        if ctx.secret && writes && self.ensure == Ensure::Present && self.mode.is_none() {
            warn_if_exposed(
                ctx,
                path,
                meta.as_ref().map_or(NEW_FILE, |m| m.mode()),
                Advice::SetMode,
            );
        }

        if is_link && !changes.is_empty() {
            bail!(
                "{} is a symlink; declare its target instead",
                path.display()
            );
        }
        if self.copies_folder() || self.purge {
            self.check_folder(ctx, &mut changes)?;
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
        let (inside, own): (Vec<_>, Vec<_>) =
            changes.iter().cloned().partition(|c| c.item.is_some());
        if !own.is_empty() {
            self.apply_one(ctx, &own)?;
        }
        if self.copies_folder() || self.purge {
            self.apply_folder(ctx, &inside)?;
        }
        Ok(())
    }

    fn purges(&self, ctx: &Context) -> Result<Option<(PathBuf, Stays)>> {
        if !self.purge {
            return Ok(None);
        }
        let source = match &self.source {
            Some(source) => Source::Folder(ctx.base_dir.join(source)),
            None => Source::Nowhere,
        };
        let keep = self.kept(ctx)?;
        Ok(Some((self.clean(), Stays { source, keep })))
    }

    fn sources(&self) -> Vec<&Path> {
        let source = self.source.iter().filter(|_| self.address().is_none());
        source.map(PathBuf::as_path).collect()
    }

    fn state(&self) -> Result<Self::Handle> {
        let place = Place::find(&self.clean())?;
        let mut handle = FileHandle {
            path: place.declared().display().to_string(),
            ensure: "absent".into(),
            ..FileHandle::default()
        };
        let Some(mut meta) = place.lstat()? else {
            return Ok(handle);
        };
        let path = place.path()?;
        if meta.is_symlink() {
            handle.target = Some(link_target(&path)?);
            if self.ensure != Ensure::Link
                && let Ok(target) = fs::metadata(&path)
            {
                meta = target;
            }
        }
        handle.ensure = kind_of(&meta).into();
        handle.owner = Some(user_name(meta.uid()));
        handle.group = Some(group_name(meta.gid()));
        handle.mode = Some(mode_string(meta.mode()));
        handle.modified = Some(meta.mtime());
        if meta.is_file() {
            handle.size = Some(meta.len());
        }
        Ok(handle)
    }

    fn read(&self, property: &str, warn: &dyn Fn(String)) -> Result<Value> {
        let place = Place::find(&self.clean())?;
        let Some(mut meta) = place.lstat()? else {
            return Ok(Value::Null);
        };
        let path = place.path()?;
        let is_link = meta.is_symlink();
        let trusted = !is_link || place.trusts(&meta)?;
        if is_link {
            match fs::metadata(&path) {
                Ok(target) if self.ensure != Ensure::Link => meta = target,
                _ => return Ok(Value::Null),
            }
        }
        let none = |why: &str| {
            warn(format!(
                "{property} of {} is nil: {why}",
                place.declared().display()
            ));
            Ok(Value::Null)
        };
        // A user can have a link lead to what only root may read.
        let foreign = "it is a link that another user made";
        if property == "files" {
            return match meta.is_dir() {
                true if trusted => Ok(names_in(&path)?.into()),
                true => none(foreign),
                false => Ok(Value::Null),
            };
        }
        if !meta.is_file() {
            return Ok(Value::Null);
        }
        if !trusted {
            return none(foreign);
        }
        let file = match Self::open_current(&place, is_link) {
            Ok(file) => file,
            Err(e) => return none(&format!("{e:#}")),
        };
        if property == "sha256" {
            return Ok(sha256_from(file)?.into());
        }
        let mut bytes = vec![];
        file.take(MAX_READ + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_READ {
            return none("it is larger than 16 MiB");
        }
        match String::from_utf8(bytes) {
            Ok(text) => Ok(text.into()),
            Err(_) => none("it is not text in UTF-8"),
        }
    }

    fn stays(property: &str, change: &Change) -> bool {
        match &*change.property {
            // In a folder that is copied.
            _ if change.item.is_some() => !["files", "modified"].contains(&property),
            "content" => !["sha256", "size", "modified"].contains(&property),
            "owner" | "group" | "mode" => true,
            _ => false,
        }
    }

    fn looks_at(&self) -> Vec<PathBuf> {
        vec![self.clean()]
    }
}

/// The names of what is in a folder, sorted.
fn names_in(path: &Path) -> Result<Vec<String>> {
    let name = |entry: std::io::Result<fs::DirEntry>| {
        Ok(entry?.file_name().to_string_lossy().into_owned())
    };
    let mut names = fs::read_dir(path)?.map(name).collect::<Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

/// Show what changes in the file at `path`, whose metadata is `meta` if it exists.
pub(super) fn print_diff(
    path: &Path,
    meta: Option<&fs::Metadata>,
    mode: Option<u32>,
    old: &[u8],
    new: &[u8],
) {
    output::diff(&file::diff(path, meta, mode, old, new));
}
