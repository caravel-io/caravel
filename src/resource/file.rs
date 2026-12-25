use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, chown, fchown};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use nix::unistd::{Gid, Group, Uid, User};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Context, Resource, State};
use crate::report::Change;

/// Files larger than this are not returned to Lua as `content`.
const MAX_CONTENT: u64 = 1024 * 1024;

#[derive(Deserialize, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
    Directory,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub path: PathBuf,
    #[serde(default)]
    pub ensure: Ensure,
    pub content: Option<String>,
    /// File to copy content from; relative paths start at the manifest's directory.
    pub source: Option<PathBuf>,
    pub owner: Option<String>,
    pub group: Option<String>,
    /// Octal string such as "0644".
    pub mode: Option<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Set ownership and mode on the object at `path` itself. The descriptor pins the inode,
/// so swapping the path for a symlink cannot redirect the change.
fn set_metadata(path: &Path, uid: Option<u32>, gid: Option<u32>, mode: Option<u32>) -> Result<()> {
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

impl File {
    /// The declared path without "//", "/./" or a trailing slash. All operations use
    /// this: "link/" would otherwise be followed as a directory.
    fn clean(&self) -> PathBuf {
        self.path
            .components()
            .filter(|c| *c != Component::CurDir)
            .collect()
    }

    fn mode_bits(&self) -> Result<Option<u32>> {
        let Some(mode) = &self.mode else {
            return Ok(None);
        };
        let valid =
            (3..=4).contains(&mode.len()) && mode.bytes().all(|b| (b'0'..=b'7').contains(&b));
        if !valid {
            bail!("mode must be an octal string such as \"0644\", got {mode:?}");
        }
        Ok(Some(u32::from_str_radix(mode, 8)?))
    }

    fn desired_content(&self, ctx: &Context) -> Result<Option<Vec<u8>>> {
        if let Some(content) = &self.content {
            return Ok(Some(content.clone().into_bytes()));
        }
        let Some(source) = &self.source else {
            return Ok(None);
        };
        let path = ctx.manifest_dir.join(source);
        let bytes =
            fs::read(&path).with_context(|| format!("reading source {}", path.display()))?;
        Ok(Some(bytes))
    }

    /// Metadata of the path itself (symlinks are not followed), or `None` if missing.
    fn lstat(&self) -> Result<Option<fs::Metadata>> {
        match fs::symlink_metadata(self.clean()) {
            Ok(m) => Ok(Some(m)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("inspecting {}", self.path.display())),
        }
    }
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
    Ok(User::from_name(name)?.map(|u| u.uid.as_raw()))
}

fn gid_of(name: &str) -> Result<Option<u32>> {
    Ok(Group::from_name(name)?.map(|g| g.gid.as_raw()))
}

fn kind_of(meta: &fs::Metadata) -> &'static str {
    if meta.is_dir() {
        "directory"
    } else if meta.file_type().is_symlink() {
        "symlink"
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

    fn name(&self) -> String {
        self.clean().display().to_string()
    }

    fn validate(&self) -> Result<()> {
        if !self.path.is_absolute() {
            bail!("path must be absolute, got {:?}", self.path);
        }
        if self.path.components().any(|c| c == Component::ParentDir) {
            bail!("path must not contain '..'");
        }
        if self.content.is_some() && self.source.is_some() {
            bail!("set only one of content and source");
        }
        if self.ensure != Ensure::Present && (self.content.is_some() || self.source.is_some()) {
            bail!("content and source are only valid with ensure = \"present\"");
        }
        if self.ensure == Ensure::Absent
            && (self.owner.is_some() || self.group.is_some() || self.mode.is_some())
        {
            bail!("owner, group and mode are not valid with ensure = \"absent\"");
        }
        self.mode_bits()?;
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let mut meta = self.lstat()?;

        if self.ensure == Ensure::Absent {
            return Ok(match meta {
                Some(m) => vec![Change::new("ensure", kind_of(&m), "absent")],
                None => vec![],
            });
        }

        // A symlink that resolves to the wanted type satisfies the declaration, but we
        // never write through one.
        let is_link = meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        if is_link {
            meta = Some(
                fs::metadata(self.clean())
                    .with_context(|| format!("following symlink {}", self.clean().display()))?,
            );
        }

        let wanted = if self.ensure == Ensure::Directory {
            "directory"
        } else {
            "present"
        };
        let mut changes = vec![];
        match &meta {
            None => changes.push(Change::new("ensure", "absent", wanted)),
            Some(m) if kind_of(m) != wanted => bail!(
                "{} exists as {}, not {wanted}; remove it first with ensure = \"absent\"",
                self.clean().display(),
                kind_of(m)
            ),
            Some(_) => {}
        }

        if let Some(desired) = self.desired_content(ctx)? {
            let current = match meta {
                Some(_) => Some(fs::read(self.clean())?),
                None => None,
            };
            if current.as_deref() != Some(desired.as_slice()) {
                if ctx.diff {
                    print_diff(
                        &self.clean(),
                        current.as_deref().unwrap_or_default(),
                        &desired,
                    );
                }
                // Hashes only: content may hold secrets and reports leave the host.
                changes.push(Change::new(
                    "content",
                    current.map(|c| sha256_hex(&c)),
                    sha256_hex(&desired),
                ));
            }
        }

        if let Some(owner) = &self.owner {
            let current = meta.as_ref().map(|m| m.uid());
            match uid_of(owner)? {
                Some(uid) if current == Some(uid) => {}
                // In check mode the user may be created by an earlier step.
                None if !ctx.check => bail!("user {owner:?} does not exist"),
                _ => changes.push(Change::new("owner", current.map(user_name), owner.as_str())),
            }
        }
        if let Some(group) = &self.group {
            let current = meta.as_ref().map(|m| m.gid());
            match gid_of(group)? {
                Some(gid) if current == Some(gid) => {}
                None if !ctx.check => bail!("group {group:?} does not exist"),
                _ => changes.push(Change::new(
                    "group",
                    current.map(group_name),
                    group.as_str(),
                )),
            }
        }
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
                .any(|c| matches!(c.property, "owner" | "group"));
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
                self.clean().display()
            );
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<State> {
        let path = &self.clean();
        let meta = self.lstat()?;
        if self.ensure != Ensure::Absent && meta.as_ref().is_some_and(|m| m.is_symlink()) {
            bail!("{} became a symlink", path.display());
        }

        if self.ensure == Ensure::Absent {
            if meta.is_some_and(|m| m.is_dir()) {
                fs::remove_dir(path)
                    .with_context(|| format!("removing directory {}", path.display()))?;
            } else {
                fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            }
            return Ok(State::new());
        }

        let uid = match &self.owner {
            Some(o) => Some(uid_of(o)?.with_context(|| format!("user {o:?} does not exist"))?),
            None => None,
        };
        let gid = match &self.group {
            Some(g) => Some(gid_of(g)?.with_context(|| format!("group {g:?} does not exist"))?),
            None => None,
        };
        let mode = self.mode_bits()?;
        let rewrite = changes.iter().any(|c| c.property == "content")
            || (meta.is_none() && self.ensure == Ensure::Present);

        if rewrite {
            // Write beside the target and rename, so readers never see a partial file.
            let dir = path.parent().context("path has no parent directory")?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)
                .with_context(|| format!("creating a file in {}", dir.display()))?;
            tmp.write_all(&self.desired_content(ctx)?.unwrap_or_default())?;

            // Unspecified metadata is carried over from the file being replaced, except
            // that setuid and setgid do not survive a change of owner or group.
            let uid = uid.or_else(|| meta.as_ref().map(|m| m.uid()));
            let gid = gid.or_else(|| meta.as_ref().map(|m| m.gid()));
            let mode = mode.unwrap_or_else(|| match &meta {
                Some(m) if uid != Some(m.uid()) || gid != Some(m.gid()) => m.mode() & 0o1777,
                Some(m) => m.mode() & 0o7777,
                None => 0o644,
            });
            // Through the descriptor, and chown first because it clears setuid.
            let file = tmp.as_file();
            fchown(file, uid, gid)?;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            file.sync_all()?;
            let written = file.metadata()?.ino();
            tmp.persist(path)
                .with_context(|| format!("replacing {}", path.display()))?;
            // Someone who owns the directory can swap the temporary file before the rename.
            if fs::symlink_metadata(path)?.ino() != written {
                bail!("{} was tampered with while being written", path.display());
            }
        } else {
            let created = meta.is_none();
            if created {
                fs::create_dir(path)
                    .with_context(|| format!("creating directory {}", path.display()))?;
            }
            let mode = if created {
                // Keep the setgid bit inherited from the parent unless a mode was given.
                Some(match mode {
                    Some(mode) => mode,
                    None => 0o755 | (fs::symlink_metadata(path)?.mode() & 0o2000),
                })
            } else {
                // Reapply the existing mode, which chown may have stripped.
                changes
                    .iter()
                    .find(|c| c.property == "mode")
                    .and_then(|c| c.new.as_str())
                    .and_then(|m| u32::from_str_radix(m, 8).ok())
                    .or(mode)
                    .or_else(|| meta.as_ref().map(|m| m.mode() & 0o7777))
            };
            set_metadata(path, uid, gid, mode)?;
        }
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let mut state = State::new();
        state.insert("path".into(), json!(self.clean()));
        let Some(mut meta) = self.lstat()? else {
            state.insert("ensure".into(), json!("absent"));
            return Ok(state);
        };
        if meta.file_type().is_symlink()
            && let Ok(target) = fs::metadata(self.clean())
        {
            meta = target;
        }
        state.insert("ensure".into(), json!(kind_of(&meta)));
        state.insert("owner".into(), json!(user_name(meta.uid())));
        state.insert("group".into(), json!(group_name(meta.gid())));
        state.insert("mode".into(), json!(mode_string(meta.mode())));
        if meta.is_file() {
            state.insert("size".into(), json!(meta.len()));
            if meta.len() <= MAX_CONTENT {
                // Unreadable or binary files simply have no `content`.
                if let Ok(bytes) = fs::read(self.clean()) {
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

fn print_diff(path: &Path, old: &[u8], new: &[u8]) {
    let (Ok(old), Ok(new)) = (std::str::from_utf8(old), std::str::from_utf8(new)) else {
        println!("binary content of {} differs", path.display());
        return;
    };
    let name = path.display().to_string();
    print!(
        "{}",
        similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .header(&name, &name)
    );
}
