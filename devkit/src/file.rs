//! Files that a resource manages: read and replaced so that another user cannot make root write
//! somewhere else, and nobody ever sees half a file.
//!
//! [`File`] is what most resources need. The functions below it are what Caravel's own resources
//! build on.

use std::fs::{self, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, anyhow, bail};
use sha2::{Digest as _, Sha256};
use xattr::FileExt;

use crate::common::{
    SENSITIVE, check_path, clean, clean_environment, group_id, group_of_id, owner_user, parse_mode,
    sha256_hex, user_of_id,
};
use crate::place::Place;
use crate::{Change, Context, command};

/// The mode of a new file, as Linux makes them with the umask that Caravel sets.
pub const NEW_FILE: u32 = 0o644;

/// A file, by its path and what its permissions should be.
///
/// ```no_run
/// # use caravel_devkit::prelude::*;
/// # fn example(ctx: &Context) -> Result<()> {
/// let file = File::at("/etc/motd").mode("0644");
/// let text = file.read()?.unwrap_or_default();
/// let new = text + "ahoy\n";
/// if !file.check(ctx, &new)?.is_empty() {
///     file.write(ctx, &new)?;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct File {
    path: PathBuf,
    owner: Option<String>,
    group: Option<String>,
    mode: Option<String>,
    validate: Option<String>,
}

impl File {
    /// The file at an absolute path.
    pub fn at(path: impl AsRef<Path>) -> Self {
        Self {
            path: clean(path.as_ref()),
            owner: None,
            group: None,
            mode: None,
            validate: None,
        }
    }

    /// Name of the user it should belong to. Left alone if `None`, as with the group and mode.
    pub fn owner<'a>(mut self, owner: impl Into<Option<&'a str>>) -> Self {
        self.owner = owner.into().map(str::to_string);
        self
    }

    /// Name of the group it should belong to.
    pub fn group<'a>(mut self, group: impl Into<Option<&'a str>>) -> Self {
        self.group = group.into().map(str::to_string);
        self
    }

    /// Its mode in octal, such as `"0640"`. A new file without one gets `0644`, with a
    /// warning if the declaration holds a decrypted secret.
    pub fn mode<'a>(mut self, mode: impl Into<Option<&'a str>>) -> Self {
        self.mode = mode.into().map(str::to_string);
        self
    }

    /// A shell command that must succeed before new content is put in place, such as
    /// `"visudo -cf %s"`. `%s` is the file to check.
    pub fn validate<'a>(mut self, command: impl Into<Option<&'a str>>) -> Self {
        self.validate = command.into().map(str::to_string);
        self
    }

    /// Reject a path, mode or command that cannot be right. For [`crate::Resource::validate`].
    pub fn check_parameters(&self) -> Result<()> {
        check_path(&self.path)?;
        self.bits()?;
        check_validate(self.validate.as_deref())
    }

    fn bits(&self) -> Result<Option<u32>> {
        self.mode.as_deref().map(parse_mode).transpose()
    }

    /// Its text, or `None` if there is no file. Something else there is an error, such as a
    /// folder or a symbolic link.
    pub fn read(&self) -> Result<Option<String>> {
        let Some(bytes) = self.read_bytes()? else {
            return Ok(None);
        };
        let text = String::from_utf8(bytes);
        let text = text.with_context(|| format!("{} is not UTF-8 text", self.path.display()));
        text.map(Some)
    }

    /// The same for a file that need not be text.
    pub fn read_bytes(&self) -> Result<Option<Vec<u8>>> {
        let found = Place::find(&self.path)?.read()?;
        Ok(found.map(|(_, content)| content))
    }

    /// What differs from a file with this content and these permissions. Shows a diff if someone
    /// asked for that and the resource is not `sensitive`.
    pub fn check(&self, ctx: &Context, content: impl AsRef<[u8]>) -> Result<Vec<Change>> {
        self.compare(ctx, content.as_ref(), Advice::SetMode)
    }

    fn compare(&self, ctx: &Context, content: &[u8], advice: Advice) -> Result<Vec<Change>> {
        let old = self.found(ctx)?;
        let mut changes = vec![];
        if old.is_none() {
            changes.push(Change::new("ensure", "absent", "present"));
        }
        let old = old.map(|(_, old)| old);
        if old.as_deref() != Some(content) {
            self.show_diff(ctx, content)?;
            let hash = |bytes: &[u8]| match ctx.sensitive {
                true => SENSITIVE.to_string(),
                false => sha256_hex(bytes),
            };
            let old = old.as_deref().map(hash);
            changes.push(Change::new("content", old, hash(content)));
        }
        changes.extend(self.permissions(ctx, advice)?);
        Ok(changes)
    }

    /// What would differ if the content becomes what `edit` makes of it, for a file that something
    /// else owns, such as one setting in it. `edit` gets `None` if there is no file.
    ///
    /// Unlike [`File::check`], this only warns about a secret that every user can read when
    /// something changes, as whoever wants it that way cannot say so here.
    pub fn check_edit(
        &self,
        ctx: &Context,
        edit: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>>,
    ) -> Result<Vec<Change>> {
        let current = self.found(ctx)?.map(|(_, content)| content);
        let new = edit(current.as_deref())?;
        if current.as_ref() != Some(&new) {
            return self.compare(ctx, &new, Advice::SetModeOfFile);
        }
        self.permissions(ctx, Advice::None)
    }

    /// Put in place what `edit` makes of the content. Fails if something else changes the file
    /// meanwhile, as that change would be lost.
    pub fn edit(
        &self,
        ctx: &Context,
        edit: impl FnOnce(Option<&[u8]>) -> Result<Vec<u8>>,
    ) -> Result<()> {
        let place = Place::find(&self.path)?;
        let (meta, current) = place.read()?.unzip();
        let new = edit(current.as_deref())?;
        self.replace(ctx, &place, meta.as_ref(), &new, true)
    }

    /// What differs in its owner, group and mode.
    pub fn check_permissions(&self, ctx: &Context) -> Result<Vec<Change>> {
        self.permissions(ctx, Advice::SetMode)
    }

    fn permissions(&self, ctx: &Context, advice: Advice) -> Result<Vec<Change>> {
        let found = self.found(ctx)?;
        let meta = found.as_ref().map(|(meta, _)| meta);
        let (owner, group) = (self.owner.as_deref(), self.group.as_deref());
        let mut changes = check_ownership(ctx, meta, owner, group)?;
        let old = meta.map(|m| m.mode() & 0o7777);
        if let Some(mode) = self.bits()? {
            if old != Some(mode) {
                changes.push(Change::new("mode", old.map(mode_string), mode_string(mode)));
            }
            return Ok(changes);
        }
        if advice != Advice::None && ctx.secret && !ctx.may_be_supplied() {
            let mode = meta.map_or(NEW_FILE, |m| m.mode());
            if let Some(warning) = exposed(&self.path, mode, advice) {
                ctx.warn(warning);
            }
        }
        if let Some(meta) = meta {
            let changing = |what: &str| changes.iter().any(|c| c.property == what);
            let kept = kept_mode(meta, changing("owner"), changing("group"));
            if old != Some(kept) {
                changes.push(Change::new(
                    "mode",
                    mode_string(meta.mode()),
                    mode_string(kept),
                ));
            }
        }
        Ok(changes)
    }

    /// The file as it is. Its folder must exist, or be something that an earlier resource makes.
    fn found(&self, ctx: &Context) -> Result<Option<(Metadata, Vec<u8>)>> {
        let place = Place::find(&self.path)?;
        ctx.need(place.parent())?;
        place.read()
    }

    /// Show how this content differs from what the file has now, if someone asked for diffs and
    /// the resource is not `sensitive`. [`File::check`] does this too.
    pub fn show_diff(&self, ctx: &Context, content: impl AsRef<[u8]>) -> Result<()> {
        if ctx.diff && !ctx.sensitive {
            let found = Place::find(&self.path)?.read()?;
            let (meta, old) = found.unzip();
            let old = old.unwrap_or_default();
            let mode = self.bits()?;
            ctx.show(diff(
                &self.path,
                meta.as_ref(),
                mode,
                &old,
                content.as_ref(),
            ));
        }
        Ok(())
    }

    /// Put this content in place, with these permissions. What is not set is kept as it was,
    /// extended attributes such as SELinux labels included.
    pub fn write(&self, ctx: &Context, content: impl AsRef<[u8]>) -> Result<()> {
        let place = Place::find(&self.path)?;
        let meta = place.read()?.map(|(meta, _)| meta);
        self.replace(ctx, &place, meta.as_ref(), content.as_ref(), false)
    }

    fn replace(
        &self,
        ctx: &Context,
        place: &Place,
        meta: Option<&Metadata>,
        content: &[u8],
        edits: bool,
    ) -> Result<()> {
        let (owner, group) = (self.owner.as_deref(), self.group.as_deref());
        let new = Replacement {
            uid: owner.map(owner_user).transpose()?.map(|u| u.uid.as_raw()),
            gid: group.map(group_id).transpose()?,
            mode: self.bits()?,
            validate: self.validate.as_deref(),
            sensitive: ctx.sensitive,
            edits,
        };
        new.put(place, meta, content, || {})
    }

    /// Delete the file, if it is there.
    pub fn remove(&self) -> Result<()> {
        let place = Place::find(&self.path)?;
        if place.read()?.is_some() {
            fs::remove_file(place.path()?)
                .with_context(|| format!("removing {}", self.path.display()))?;
        }
        Ok(())
    }
}

/// How a file changes, as text for people. Its metadata is `meta` if it exists, and `mode` is the
/// declared one.
///
/// Not if only some users can read it, now or after the change. It may hold a secret that the new content no longer has, so
/// that nothing else says it is one, and what is shown often ends up in a log.
pub fn diff(
    path: &Path,
    meta: Option<&Metadata>,
    mode: Option<u32>,
    old: &[u8],
    new: &[u8],
) -> String {
    let name = path.display().to_string();
    if [meta.map(|m| m.mode()), mode]
        .iter()
        .flatten()
        .any(|mode| mode & 0o004 == 0)
    {
        return format!("not showing the diff of {name}, as not every user can read it");
    }
    let (Ok(old), Ok(new)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
        return format!("binary content of {name} differs");
    };
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .header(&name, &name)
        .to_string()
}

/// The rights of a file or directory beyond its mode. A new owner starts without those that the
/// old one gave.
pub const ACLS: [&str; 2] = ["system.posix_acl_access", "system.posix_acl_default"];

/// The mode that a file or directory keeps if none is declared, given whether its owner and group change.
pub fn kept_mode(meta: &Metadata, new_owner: bool, new_group: bool) -> u32 {
    let mode = meta.mode() & 0o7777;
    match new_owner || new_group {
        true => mode & !lost_bits(mode, new_owner, meta.is_dir()),
        false => mode,
    }
}

/// The bits of `mode` to take away when the owner or group changes and no mode is declared.
///
/// setuid and setgid would now lend the rights of someone else. The old owner also chose who may
/// write: a user can make a file that everyone can change, and wait for it to become root's.
fn lost_bits(mode: u32, new_owner: bool, is_dir: bool) -> u32 {
    let mut lost = if is_dir { 0 } else { 0o6000 };
    if new_owner {
        lost |= 0o022;
    }
    mode & lost
}

/// What to say about a secret in a file that every user can read.
#[derive(Clone, Copy, PartialEq)]
pub enum Advice {
    /// Nothing.
    None,
    /// To set the `mode` of the resource itself.
    SetMode,
    /// The same for a resource that has no `mode`, as it only changes a part of the file.
    SetModeOfFile,
}

/// What to warn of if a file at `path` with this mode holds a decrypted secret and no mode is
/// declared: every user can read it. That may be what a service needs, so it is no error.
pub fn exposed(path: &Path, mode: u32, advice: Advice) -> Option<String> {
    let advice = match advice {
        Advice::None => return None,
        Advice::SetMode => "`mode` to \"0600\"",
        Advice::SetModeOfFile => "`mode = \"0600\"` on the File that it belongs to",
    };
    (mode & 0o004 != 0).then(|| {
        format!(
            "{} holds a secret, but every user can read it (mode {}); recommend setting {advice}",
            path.display(),
            mode_string(mode)
        )
    })
}

/// Carry ACLs, SELinux labels and other extended attributes over to a replacement.
/// File capabilities are dropped, as they would be by writing to the file in place, and ACLs if
/// there is a `new_owner`.
fn copy_xattrs(from: &Path, to: &fs::File, new_owner: bool) -> Result<()> {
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
        if new_owner && ACLS.iter().any(|acl| name == *acl) {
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

/// The program that gives files the labels of the policy.
pub const RESTORECON: &str = "/sbin/restorecon";

/// Whether SELinux is in use, enforcing or not.
pub fn has_selinux() -> bool {
    Path::new("/sys/fs/selinux/enforce").exists() && Path::new(RESTORECON).exists()
}

/// Give a newly created path the label the SELinux policy wants for it.
pub fn label(path: &Path) -> Result<()> {
    if !has_selinux() {
        return Ok(());
    }
    let mut command = Command::new(RESTORECON);
    command::run_ok(command.arg("-R").arg(path), command::MINUTES).map(|_| ())
}

fn run_validate(validate: &str, candidate: &Path, sensitive: bool) -> Result<()> {
    // The path is passed as $1 so that spaces in it need no quoting.
    let script = validate.replace("%s", "\"$1\"");
    let mut shell = Command::new("/bin/sh");
    shell
        .args(["-c", &script, "validate"])
        .arg(candidate)
        .env_clear()
        .envs(clean_environment(None));
    let output = command::run(&mut shell, command::MINUTES)?;
    if !output.status.success() {
        let detail = if sensitive {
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

/// New content for a file, and what its permissions should be if that is known.
pub struct Replacement<'a> {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub mode: Option<u32>,
    pub validate: Option<&'a str>,
    /// Do not say what `validate` printed.
    pub sensitive: bool,
    /// The content was made from that of the file being replaced, so fail if that has changed since,
    /// or if there was none and now there is.
    pub edits: bool,
}

/// How the names of temporary files for `path` begin. Names can be too long to be a part of it.
fn temporary_prefix(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    let hash = Sha256::digest(name.as_encoded_bytes());
    format!(".caravel-{}-", hex::encode(&hash[..6]))
}

/// Remove what a run left that was killed while it wrote the same file. Something else may be writing it right now, so
/// only what is old. If it cannot be removed, that is no reason to fail.
fn remove_leftovers(dir: &Path, prefix: &str) {
    let hour = std::time::Duration::from_secs(3600);
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let ours = entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(prefix.as_bytes());
        // Of the entry itself, not of what a link leads to.
        let old = || {
            let meta = entry.metadata().ok().filter(|m| m.is_file())?;
            meta.modified().ok()?.elapsed().ok()
        };
        if ours && old().is_some_and(|age| age > hour) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

impl Replacement<'_> {
    /// Write beside the target and rename, so readers never see a partial file. `meta` is that of
    /// the file being replaced, if there is one. `ready` is called just before the rename, when
    /// nothing but that can fail any more.
    pub fn put(
        &self,
        place: &Place,
        meta: Option<&Metadata>,
        mut content: impl Read,
        ready: impl FnOnce(),
    ) -> Result<()> {
        let (path, at) = (place.declared(), &place.path()?);
        let dir = path.parent().context("path has no parent directory")?;
        let prefix = temporary_prefix(path);
        remove_leftovers(&place.parent()?, &prefix);
        let mut tmp = tempfile::Builder::new()
            .prefix(&prefix)
            .tempfile_in(place.parent()?)
            .with_context(|| format!("creating a file in {}", dir.display()))?;
        // While this is open, no other file can get its inode. It cannot be written to, so `validate` may execute the file.
        let written = fs::File::open(tmp.path())?;
        let same = |a: &Metadata, b: &Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
        let tampered = || anyhow!("{} was tampered with while being written", path.display());
        if !same(&written.metadata()?, &tmp.as_file().metadata()?) {
            return Err(tampered());
        }
        std::io::copy(&mut content, tmp.as_file_mut())
            .with_context(|| format!("writing {}", path.display()))?;

        // Unspecified metadata is carried over from the file being replaced, apart from what
        // does not survive a change of owner or group.
        let uid = self.uid.or_else(|| meta.map(|m| m.uid()));
        let gid = self.gid.or_else(|| meta.map(|m| m.gid()));
        let new_owner = meta.is_some_and(|m| uid != Some(m.uid()));
        let mode = self.mode.unwrap_or_else(|| match meta {
            Some(m) => kept_mode(m, new_owner, gid != Some(m.gid())),
            None => NEW_FILE,
        });
        // Through the descriptor, and chown first because it clears setuid.
        let file = tmp.as_file();
        fchown(file, uid, gid).with_context(|| format!("changing owner of {}", path.display()))?;
        if meta.is_some() {
            // It got the default ACL of its folder, which the old file need not have.
            if file.get_xattr(ACLS[0]).is_ok_and(|acl| acl.is_some()) {
                file.remove_xattr(ACLS[0])
                    .with_context(|| format!("removing the ACL of {}", path.display()))?;
            }
            copy_xattrs(at, file, new_owner)?;
        }
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        // Close the writable descriptor so that validators may execute the file.
        let candidate = tmp.into_temp_path();
        if let Some(validate) = self.validate {
            // The path to work with means nothing to another program.
            let name = candidate.file_name().context("no file name")?;
            let before = written.metadata()?;
            run_validate(validate, &dir.join(name), self.sensitive)?;
            // The time of the last change is that of anything: content, owner, mode, links and attributes.
            let state = |m: &Metadata| (m.len(), m.mode(), m.ctime(), m.ctime_nsec());
            let now = fs::symlink_metadata(&candidate).ok();
            if now.is_none_or(|now| !same(&now, &before) || state(&now) != state(&before)) {
                bail!(
                    "validate changed the file that it has to check, so {} was left as it is",
                    path.display()
                );
            }
        }
        if self.edits {
            let id = |m: &Metadata| (m.ino(), m.len(), m.mtime(), m.mtime_nsec());
            if place.lstat()?.as_ref().map(id) != meta.map(id) {
                bail!(
                    "something else changed {} at the same time; run it again",
                    path.display()
                );
            }
        }
        ready();
        if let Err(e) = candidate.persist(at) {
            if e.error.raw_os_error() == Some(nix::libc::EBUSY) {
                bail!("{} is a mount point and cannot be replaced", path.display());
            }
            return Err(e.error).with_context(|| format!("replacing {}", path.display()));
        }
        // Someone who owns the directory can swap the temporary file before the rename.
        if !same(&fs::symlink_metadata(at)?, &written.metadata()?) {
            return Err(tampered());
        }
        if meta.is_none() {
            label(path)?;
        }
        Ok(())
    }
}

/// What differs in the owner and group of a file.
pub fn check_ownership(
    ctx: &Context,
    meta: Option<&Metadata>,
    owner: Option<&str>,
    group: Option<&str>,
) -> Result<Vec<Change>> {
    let mut changes = vec![];
    if let Some(owner) = owner {
        let current = meta.map(|m| m.uid());
        let wanted = ctx.need(owner_user(owner))?.map(|u| u.uid.as_raw());
        if wanted.is_none() || wanted != current {
            changes.push(Change::new("owner", current.map(user_name), owner));
        }
    }
    if let Some(group) = group {
        let current = meta.map(|m| m.gid());
        let wanted = ctx.need(group_id(group))?;
        if wanted.is_none() || wanted != current {
            changes.push(Change::new("group", current.map(group_name), group));
        }
    }
    Ok(changes)
}

pub fn check_validate(validate: Option<&str>) -> Result<()> {
    if validate.is_some_and(|v| !v.contains("%s")) {
        bail!("validate must contain %s, the path of the file to check");
    }
    Ok(())
}

pub fn user_name(uid: u32) -> String {
    match user_of_id(uid) {
        Ok(Some(user)) => user.name,
        _ => uid.to_string(),
    }
}

pub fn group_name(gid: u32) -> String {
    match group_of_id(gid) {
        Ok(Some(group)) => group.name,
        _ => gid.to_string(),
    }
}

pub fn mode_string(mode: u32) -> String {
    format!("{:04o}", mode & 0o7777)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_killed_run_left_is_removed_when_it_is_old() {
        let dir = tempfile::TempDir::new().unwrap();
        let prefix = temporary_prefix(&dir.path().join("f"));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
        let make = |name: &str, aged: bool| {
            let file = fs::File::create(dir.path().join(name)).unwrap();
            if aged {
                file.set_modified(old).unwrap();
            }
        };
        let (ours, new) = (format!("{prefix}abc"), format!("{prefix}def"));
        let other = format!("{}abc", temporary_prefix(Path::new("/g")));
        make(&ours, true);
        make(&new, false);
        make(&other, true);
        remove_leftovers(dir.path(), &prefix);
        let left = |name: &str| dir.path().join(name).exists();
        assert_eq!((left(&ours), left(&new), left(&other)), (false, true, true));
    }

    #[test]
    fn an_edit_notices_what_others_do_at_the_same_time() {
        let dir = tempfile::TempDir::new().unwrap();
        // On macOS, the folder for temporary files is behind a link.
        let path = dir.path().canonicalize().unwrap().join("f");
        let (file, ctx) = (File::at(&path), Context::default());
        let add = |old: Option<&[u8]>| Ok([old.unwrap_or_default(), b"mine\n"].concat());

        // Someone makes the file, or changes it, after it was read.
        for text in ["theirs\n", "theirs, longer\n"] {
            let edited = file.edit(&ctx, |old| {
                fs::write(&path, text).unwrap();
                add(old)
            });
            let error = edited.unwrap_err().to_string();
            assert!(error.contains("something else changed"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        file.edit(&ctx, add).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs, longer\nmine\n");
        fs::remove_file(&path).unwrap();
        file.edit(&ctx, add).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine\n");
    }

    #[test]
    fn a_new_owner_or_group_ends_some_rights() {
        let left = |mode, new_owner, is_dir| mode & !lost_bits(mode, new_owner, is_dir);
        assert_eq!(left(0o6777, true, false), 0o755);
        assert_eq!(left(0o0600, true, false), 0o600);
        // The owner, who gave the group its rights, is still the same.
        assert_eq!(left(0o6664, false, false), 0o664);
        // On a directory, setgid is about the group of new files.
        assert_eq!(left(0o2775, true, true), 0o2755);
        assert_eq!(left(0o3777, false, true), 0o3777);
    }
}
