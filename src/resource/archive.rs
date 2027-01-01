//! Software that comes as an archive.

use std::ffi::{OsStr, OsString};
use std::fs::{self, Permissions};
use std::io::{ErrorKind, Read as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use caravel_protocol::download::{self, TooLarge, download, expect_sha256, is_address, sha256_of};
use nix::unistd::geteuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    Ensure, Owner, check_path, clean, download_dir, ids, owner_user, refuse_secret_address,
    supported, tool,
};
use super::file::refuse_mounts;
use super::mount;
use super::selinux::label_all;
use super::{Context, Resource};
use crate::address::without_password;
use crate::command;
use crate::place::{Place, PrivateDir};
use crate::report::Change;

/// A folder with the contents of an archive, such as software that is not in a package.
///
/// The folder belongs to the archive. **When any parameter changes, the whole folder is
/// replaced**, along with anything that was added to it, so keep configuration and data
/// elsewhere. A folder that already holds something else is an error. The new version is
/// unpacked beside the old one first, so if that fails, the old one stays.
///
/// Caravel notes in `.caravel-archive`, inside the folder, which archive it came from. It does
/// not notice when someone edits the files.
///
/// It unpacks what `tar` can, and `.zip` files if `unzip` is installed. What kind of archive it is
/// follows from the content, not from the name. `tar` needs a program for each kind of compression, such
/// as `zstd` for `.tar.zst`, which Debian and Ubuntu do not install by default: declare the
/// package first. A `.gz` of a single file is not an archive, and is an error. Files are never
/// setuid, or writable by other users than their owner.
///
/// The disk needs room for the old and the new folder at once, and
/// `/var/tmp` for a download. If the disk is full, the old folder stays. A file system that is
/// mounted at `path` cannot be replaced, so use a folder inside it.
///
/// ```lua
/// caravel.core.Archive{
///   path   = "/opt/node",
///   source = "https://nodejs.org/dist/v24.0.0/node-v24.0.0-linux-x64.tar.xz",
///   strip  = 1,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    /// Absolute path of the folder. The one it is in must exist.
    pub path: PathBuf,
    /// Whether it should be there. Defaults to `"present"`. `"absent"` deletes the folder with
    /// everything in it.
    #[serde(default)]
    pub ensure: Ensure,
    /// The archive: an address, or a file in the project such as `"files/app.tar.gz"`. An
    /// `http://` address needs `sha256`. Required unless `ensure = "absent"`.
    pub source: Option<String>,
    /// SHA-256 of the archive. Anything else is refused. Without it, Caravel trusts what the
    /// server sends, and downloads again only when `source` changes. So an address that always
    /// has the latest version is downloaded once.
    pub sha256: Option<String>,
    /// How many folders to leave out at the top. Many archives hold a single folder, such as
    /// `app-1.2/`: `1` unpacks what is in it. Defaults to `0`.
    #[serde(default)]
    pub strip: u32,
    /// The most disk space that the download may take, and the same for what comes out of it, such as `"500MB"` or
    /// `"20GB"`. Caravel stops at that point and leaves the old folder as it was, so that a broken or hostile archive
    /// cannot fill the disk. Defaults to `"10GB"`.
    pub max_size: Option<String>,
    /// Owner of the folder and everything in it. Defaults to the user running Caravel.
    pub owner: Option<Owner>,
    /// Group of the folder and everything in it. Defaults to that of the user running Caravel.
    pub group: Option<Owner>,
}

/// What an `Archive` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct ArchiveHandle {
    /// The normalized path.
    path: String,
    /// Where the archive in the folder came from; `nil` if there is none.
    source: Option<String>,
    /// SHA-256 of that archive.
    sha256: Option<String>,
}

const NOTE: &str = ".caravel-archive";
const NOTE_HEADER: &str = "# Written by Caravel: the archive that this folder came from.\n";
const MAX_SIZE: &str = "10GB";
const MAX_SIZE_HINT: &str = "if that is right, set max_size";
const UNPACK_TIMEOUT: Option<Duration> = Some(Duration::from_secs(1800));

/// What is in [`NOTE`].
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Note {
    source: String,
    sha256: String,
    strip: u32,
    owner: Option<Owner>,
    group: Option<Owner>,
}

/// What is at the path now.
enum Current {
    Nothing,
    Archive(Note),
}

/// Unpack into `into`, which is empty. It can be a path that only this process can use, so
/// the program starts in it.
fn unpack(archive: &Path, into: &Path, limit: u64) -> Result<()> {
    let mut start = [0; 4];
    let is_zip = fs::File::open(archive)?.read_exact(&mut start).is_ok() && start == *b"PK\x03\x04";
    let mut command = if is_zip {
        if !["/usr/bin/unzip", "/bin/unzip"]
            .iter()
            .any(|p| Path::new(p).exists())
        {
            bail!("a .zip needs unzip; declare the package \"unzip\" first");
        }
        let mut command = tool("unzip");
        command.arg("-q").arg(archive);
        command
    } else {
        let mut command = tool("tar");
        command
            .args([
                "--extract",
                "--no-same-owner",
                "--same-permissions",
                "--file",
            ])
            .arg(archive);
        command
    };
    let too_large = || anyhow!("it takes more than {limit} bytes when unpacked; {MAX_SIZE_HINT}");
    command.current_dir(into);
    let output = download::run_limited(&mut command, UNPACK_TIMEOUT, into, limit, &too_large)?;
    if !output.status.success() {
        let why = output.explain();
        if why.contains("Cannot exec") {
            bail!(
                "unpacking failed, as a program that tar needs for it is not installed; declare its package first: {why}"
            );
        }
        bail!("unpacking failed: {why}");
    }
    // Some of what is no archive is an empty one to tar, such as a .gz of one file.
    if fs::read_dir(into)?.next().is_none() {
        bail!(
            "nothing came out of it; it is empty, or not an archive, such as a .gz of a single file"
        );
    }
    Ok(())
}

/// What the folders to unpack in begin with. The rest is random.
fn staging_prefix(path: &Path) -> OsString {
    let mut prefix = OsString::from(".caravel-");
    prefix.push(path.file_name().unwrap_or_default());
    prefix.push("-");
    prefix
}

/// Delete what a run left that was killed. Only one run at a time gets here. Where another user can
/// rename things, it could be anything, so it is left alone.
fn tidy(parent: &Path, prefix: &OsStr) -> Result<()> {
    let me = geteuid().as_raw();
    let meta = fs::metadata(parent)?;
    if meta.uid() != me || meta.mode() & 0o022 != 0 {
        return Ok(());
    }
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let (name, meta) = (entry.file_name(), entry.metadata()?);
        let random = name.as_bytes().strip_prefix(prefix.as_bytes());
        let ours = random.is_some_and(|r| r.len() == 6 && r.iter().all(u8::is_ascii_alphanumeric))
            && meta.is_dir()
            && meta.uid() == me
            && meta.mode() & 0o777 == 0o700;
        if ours {
            let at = entry.path();
            refuse_mounts(&at, &at, meta.dev())?;
            // A tar that outlived its Caravel can still be writing there. It stops once its folder is
            // gone. What is left after that is for the next run, and no reason to fail.
            for _ in 0..20 {
                match fs::remove_dir_all(&at) {
                    Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => {
                        command::pause(Duration::from_millis(100))?;
                    }
                    _ => break,
                }
            }
        }
    }
    Ok(())
}

/// The folder below `top` that is left after leaving out `strip` of them.
fn stripped(top: &Path, strip: u32) -> Result<PathBuf> {
    let mut folder = top.to_path_buf();
    for _ in 0..strip {
        let mut entries = fs::read_dir(&folder)?;
        let only = match (entries.next().transpose()?, entries.next()) {
            (Some(only), None) if only.file_type()?.is_dir() => only,
            _ => bail!(
                "strip = {strip} needs an archive with a single folder at the top; this one \
                 has something else there"
            ),
        };
        folder = only.path();
    }
    Ok(folder)
}

/// Set the owner of everything in `path`, and take away risky permissions. No other user can
/// reach it yet, as it is in a [`PrivateDir`].
fn settle(path: &Path, uid: Option<u32>, gid: Option<u32>) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let kind = meta.file_type();
    if !(kind.is_dir() || kind.is_file() || kind.is_symlink()) {
        bail!("the archive holds something other than files, folders and links");
    }
    lchown(path, uid, gid)?;
    if !kind.is_symlink() {
        fs::set_permissions(path, Permissions::from_mode(meta.mode() & 0o755))?;
    }
    if kind.is_dir() {
        for entry in fs::read_dir(path)? {
            settle(&entry?.path(), uid, gid)?;
        }
    }
    Ok(())
}

/// A mounted folder cannot be moved away, and `check` has to say so.
fn refuse_mount(place: &Place) -> Result<()> {
    if mount::is_at(place.declared())? {
        bail!(
            "something is mounted at {}, so it cannot be replaced; use a folder inside it",
            place.declared().display()
        );
    }
    Ok(())
}

impl Archive {
    /// `source` as everyone may read it, in the report and in the folder: without a password.
    fn shown_source(&self) -> String {
        let source = self.source.as_deref().unwrap_or_default();
        match self.url() {
            Some(url) => without_password(url, url),
            None => source.into(),
        }
    }

    fn url(&self) -> Option<&str> {
        self.source.as_deref().filter(|s| is_address(s))
    }

    fn limit(&self) -> Result<u64> {
        let text = self.max_size.as_deref().unwrap_or(MAX_SIZE);
        match caravel_devkit::units::size(text).context("max_size")? {
            0 => bail!("max_size must be more than 0"),
            size => Ok(size),
        }
    }

    fn sha256(&self) -> Option<String> {
        self.sha256.as_ref().map(|s| s.to_ascii_lowercase())
    }

    fn ids(&self) -> Result<(Option<u32>, Option<u32>)> {
        ids(self.owner.as_ref(), self.group.as_ref())
    }

    fn note(&self) -> Result<Option<Note>> {
        let place = Place::find(&clean(&self.path).join(NOTE))?;
        let Some((_, bytes)) = place.read()? else {
            return Ok(None);
        };
        let shown = place.declared().display();
        let text = String::from_utf8(bytes).with_context(|| format!("reading {shown}"))?;
        toml::from_str(&text)
            .map(Some)
            .with_context(|| format!("reading {shown}"))
    }

    /// What is there, which is an error if it is not from an archive.
    fn current(&self, place: &Place) -> Result<Current> {
        let path = place.declared().display();
        let Some(meta) = place.lstat()? else {
            return Ok(Current::Nothing);
        };
        if !meta.is_dir() {
            bail!("{path} exists and is not a folder");
        }
        if let Some(note) = self.note()? {
            return Ok(Current::Archive(note));
        }
        if fs::read_dir(place.path()?)?.next().is_some() {
            bail!(
                "{path} holds files that are not from an Archive, which would be deleted; use \
                 another path, or empty it first"
            );
        }
        Ok(Current::Nothing)
    }

    fn fetch(&self, ctx: &Context, dir: &Path) -> Result<(PathBuf, String)> {
        let source = self.source.as_deref().context("source is required")?;
        let archive = match self.url() {
            Some(url) => {
                let to = dir.join("archive");
                let limit = Some(self.limit()?);
                download(url, &to, limit, download::TIMEOUT).map_err(|e| {
                    match e.is::<TooLarge>() {
                        true => anyhow!("{e}; {MAX_SIZE_HINT}"),
                        false => e,
                    }
                })?;
                to
            }
            None => ctx.base_dir.join(source),
        };
        let found = sha256_of(&archive)?;
        expect_sha256(&self.shown_source(), &found, self.sha256.as_deref())?;
        Ok((archive, found))
    }

    /// Unpack into `staging`, and return the finished folder.
    fn prepare(&self, ctx: &Context, staging: &Path) -> Result<PathBuf> {
        let downloads = download_dir()?;
        let (archive, sha256) = self.fetch(ctx, downloads.path())?;
        let top = staging.join("new");
        fs::create_dir(&top)?;
        unpack(&fs::canonicalize(archive)?, &top, self.limit()?)?;
        let folder = stripped(&top, self.strip)?;
        let (uid, gid) = self.ids()?;
        settle(&folder, uid, gid)?;
        fs::set_permissions(&folder, Permissions::from_mode(0o755))?;

        let note = Note {
            source: self.shown_source(),
            sha256,
            strip: self.strip,
            owner: self.owner.clone(),
            group: self.group.clone(),
        };
        let file = folder.join(NOTE);
        if fs::symlink_metadata(&file).is_ok() {
            bail!("the archive has a {NOTE} of its own");
        }
        fs::write(&file, format!("{NOTE_HEADER}{}", toml::to_string(&note)?))?;
        fs::set_permissions(&file, Permissions::from_mode(0o644))?;
        Ok(folder)
    }

    /// Move what is at the path, if anything, into `staging`.
    fn move_away(place: &Place, staging: &Path) -> Result<Option<PathBuf>> {
        let Some(meta) = place.lstat()? else {
            return Ok(None);
        };
        let at = place.path()?;
        // Deleting it would delete what is mounted there too.
        refuse_mounts(&at, place.declared(), meta.dev())?;
        let old = staging.join("old");
        fs::rename(&at, &old)
            .with_context(|| format!("moving {} away", place.declared().display()))?;
        Ok(Some(old))
    }
}

impl Resource for Archive {
    const TYPE: &'static str = "Archive";
    const NAMED_BY: &'static [&'static str] = &["path"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = ArchiveHandle;

    fn name(&self) -> String {
        clean(&self.path).display().to_string()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => vec![clean(&self.path)],
        }
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        if clean(&self.path).file_name().is_none() {
            bail!("path must not be the root folder");
        }
        if self.ensure == Ensure::Absent {
            if self.source.is_some()
                || self.sha256.is_some()
                || self.strip != 0
                || self.max_size.is_some()
                || self.owner.is_some()
                || self.group.is_some()
            {
                bail!("only path can be set with ensure = \"absent\"");
            }
            return Ok(());
        }
        let source = self.source.as_deref().context("source is required")?;
        if source.is_empty() || source.contains(|c: char| c.is_control()) {
            bail!("source must not be empty or contain control characters");
        }
        self.limit()?;
        if let Some(url) = self.url() {
            download::check_address(url, self.sha256.as_deref())?;
        }
        download::check_sha256(self.sha256.as_deref())
    }

    fn sources(&self) -> Vec<&Path> {
        let source = self.source.iter().filter(|_| self.url().is_none());
        source.map(Path::new).collect()
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        refuse_secret_address(ctx, "a download", "put the archive in the project instead")?;
        let place = Place::find(&clean(&self.path))?;
        let current = self.current(&place)?;
        let current_exists = place.lstat()?.is_some();
        if self.ensure == Ensure::Absent {
            if current_exists {
                refuse_mount(&place)?;
            }
            return Ok(match current_exists {
                true => vec![Change::new("ensure", "present", "absent")],
                false => vec![],
            });
        }
        ctx.files.claim(&place)?;
        ctx.need(place.parent())?;
        ctx.need(self.ids())?;

        let source = self.shown_source();
        let mut wanted = self.sha256();
        if self.url().is_none() {
            let path = ctx.base_dir.join(&source);
            if let Some(found) = ctx.need(sha256_of(&path))? {
                expect_sha256(&source, &found, wanted.as_deref())?;
                wanted = Some(found);
            }
        }

        let Current::Archive(note) = current else {
            refuse_mount(&place)?;
            return Ok(vec![
                Change::new("ensure", "absent", "present"),
                Change::new("source", Value::Null, source),
            ]);
        };
        let mut changes = Vec::new();
        // Also when sha256 still fits: with a new version in source and the old sha256, it
        // would otherwise stay at the old version without a word.
        if source != note.source {
            changes.push(Change::new("source", note.source, source));
        }
        if let Some(wanted) = wanted.filter(|w| *w != note.sha256) {
            changes.push(Change::new("sha256", note.sha256, wanted));
        }
        if self.strip != note.strip {
            changes.push(Change::new("strip", note.strip, self.strip));
        }
        for (property, old, new) in [
            ("owner", note.owner, &self.owner),
            ("group", note.group, &self.group),
        ] {
            if old != *new {
                changes.push(Change::new(property, json!(old), json!(new)));
            }
        }
        if !changes.is_empty() {
            refuse_mount(&place)?;
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let place = Place::find(&clean(&self.path))?;
        // Beside the folder, so that moving it into place is only a rename. Others cannot
        // look into it.
        let prefix = staging_prefix(place.declared());
        tidy(&place.parent()?, &prefix)?;
        let staging = PrivateDir::beside(&place, &prefix)?;
        if self.ensure == Ensure::Absent {
            self.current(&place)?;
            Self::move_away(&place, &staging.path())?;
        } else {
            let new = self.prepare(ctx, &staging.path())?;
            // It may have changed during the download.
            self.current(&place)?;
            let old = Self::move_away(&place, &staging.path())?;
            let at = place.path()?;
            if let Err(error) = fs::rename(&new, &at) {
                if let Some(old) = old {
                    fs::rename(old, &at).context("putting the old folder back")?;
                }
                return Err(error)
                    .with_context(|| format!("moving {} into place", place.declared().display()));
            }
            let owner = self.owner.as_deref().map(owner_user).transpose()?;
            label_all(place.declared(), owner.as_ref())?;
        }
        staging.close().context("deleting the old files")?;
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        Ok(self.note()?.is_some())
    }

    fn stays(_property: &str, change: &Change) -> bool {
        ["owner", "group", "strip"].contains(&&*change.property)
    }

    fn state(&self) -> Result<Self::Handle> {
        let (source, sha256) = self.note()?.map(|note| (note.source, note.sha256)).unzip();
        Ok(ArchiveHandle {
            path: clean(&self.path).display().to_string(),
            source,
            sha256,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(parameters: Value) -> Result<Archive> {
        let archive: Archive = serde_json::from_value(parameters)?;
        archive.validate()?;
        Ok(archive)
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let sha = "A".repeat(64);
        for good in [
            json!({ "path": "/opt/x", "source": "https://example.org/x.tar.gz" }),
            json!({ "path": "/opt/x", "source": "http://example.org/x.tar.gz", "sha256": sha }),
            json!({ "path": "/opt/x", "source": "files/x.zip", "strip": 1 }),
            json!({ "path": "/opt/x", "ensure": "absent" }),
        ] {
            assert!(archive(good.clone()).is_ok(), "{good}");
        }
        for bad in [
            json!({ "path": "/opt/x" }),
            json!({ "path": "/", "source": "x.zip" }),
            json!({ "path": "opt", "source": "x.zip" }),
            json!({ "path": "/opt/x", "source": "http://example.org/x.tar.gz" }),
            json!({ "path": "/opt/x", "source": "ftp://example.org/x", "sha256": sha }),
            json!({ "path": "/opt/x", "source": "x.zip", "sha256": "abc" }),
            json!({ "path": "/opt/x", "ensure": "absent", "source": "x.zip" }),
        ] {
            assert!(archive(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn strips_only_single_folders() {
        let temp = tempfile::tempdir().unwrap();
        let top = temp.path();
        assert!(stripped(top, 1).is_err());
        fs::create_dir_all(top.join("app-1/bin")).unwrap();
        assert_eq!(stripped(top, 0).unwrap(), top);
        assert_eq!(stripped(top, 1).unwrap(), top.join("app-1"));
        assert_eq!(stripped(top, 2).unwrap(), top.join("app-1/bin"));
        fs::write(top.join("README"), "").unwrap();
        assert!(stripped(top, 1).is_err());
    }

    #[test]
    fn notes_can_be_read_back() {
        let note = Note {
            source: "a \"b\"\\".into(),
            sha256: "c".into(),
            strip: 1,
            owner: None,
            group: Some("g".into()),
        };
        let text = format!("{NOTE_HEADER}{}", toml::to_string(&note).unwrap());
        assert_eq!(toml::from_str::<Note>(&text).unwrap(), note);
    }
}
