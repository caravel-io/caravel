//! Software that comes as an archive.

use std::fs::{self, Permissions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt, lchown};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::common::{Ensure, PATH, check_path, clean, find_group, find_user, supported};
use super::download::download;
use super::file::{label_tree, refuse_mounts};
use super::{Context, Resource, State};
use crate::command;
use crate::place::Place;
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
/// It unpacks what `tar` can, and `.zip` files if `unzip` is installed. Files are never setuid,
/// or writable by other users than their owner.
///
/// ```lua
/// caravel.core.Archive{
///   path = "/opt/node",
///   source = "https://nodejs.org/dist/v24.0.0/node-v24.0.0-linux-x64.tar.xz",
///   strip = 1,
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
    /// Owner of the folder and everything in it. Defaults to the user running Caravel.
    pub owner: Option<String>,
    /// Group of the folder and everything in it. Defaults to that of the user running Caravel.
    pub group: Option<String>,
}

/// What an `Archive` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct ArchiveHandle {
    /// The normalised path.
    path: String,
    /// Where the archive in the folder came from; `nil` if there is none.
    source: Option<String>,
    /// SHA-256 of that archive.
    sha256: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

const NOTE: &str = ".caravel-archive";
const NOTE_HEADER: &str = "# Written by Caravel: the archive that this folder came from.\n";
const DOWNLOAD_TIMEOUT: Option<Duration> = Some(Duration::from_secs(3600));
const UNPACK_TIMEOUT: Option<Duration> = Some(Duration::from_secs(1800));

/// What is in [`NOTE`].
#[derive(Serialize, Deserialize, Debug, PartialEq)]
struct Note {
    source: String,
    sha256: String,
    strip: u32,
    owner: Option<String>,
    group: Option<String>,
}

/// What is at the path now.
enum Current {
    Nothing,
    Archive(Note),
}

fn sha256_of(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..n]);
    }
}

/// Unpack into `into`, which is empty. It can be a path that only this process can use, so
/// the program starts in it.
fn unpack(archive: &Path, into: &Path) -> Result<()> {
    let mut start = [0; 4];
    let is_zip = fs::File::open(archive)?.read_exact(&mut start).is_ok() && start == *b"PK\x03\x04";
    let mut command = if is_zip {
        if !["/usr/bin/unzip", "/bin/unzip"]
            .iter()
            .any(|p| Path::new(p).exists())
        {
            bail!("a .zip needs unzip; declare the package \"unzip\" first");
        }
        let mut command = Command::new("unzip");
        command.arg("-q").arg(archive);
        command
    } else {
        let mut command = Command::new("tar");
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
    let command = command
        .current_dir(into)
        .env("PATH", PATH)
        .env("LC_ALL", "C");
    let output = command::run(command, UNPACK_TIMEOUT)?;
    if !output.status.success() {
        bail!("unpacking failed: {}", output.explain());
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
/// reach it yet.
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

impl Archive {
    fn url(&self) -> Option<&str> {
        self.source.as_deref().filter(|s| s.contains("://"))
    }

    fn sha256(&self) -> Option<String> {
        self.sha256.as_ref().map(|s| s.to_ascii_lowercase())
    }

    fn ids(&self) -> Result<(Option<u32>, Option<u32>)> {
        let uid = match &self.owner {
            Some(name) => {
                let user =
                    find_user(name)?.with_context(|| format!("user {name:?} does not exist"))?;
                Some(user.uid.as_raw())
            }
            None => None,
        };
        let gid = match &self.group {
            Some(name) => {
                let group =
                    find_group(name)?.with_context(|| format!("group {name:?} does not exist"))?;
                Some(group.gid.as_raw())
            }
            None => None,
        };
        Ok((uid, gid))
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
                download(url, &to, None, DOWNLOAD_TIMEOUT)?;
                to
            }
            None => ctx.base_dir.join(source),
        };
        let found = sha256_of(&archive)?;
        if let Some(wanted) = self.sha256().filter(|w| *w != found) {
            bail!("{source} is not the archive expected: its sha256 is {found}, not {wanted}");
        }
        Ok((archive, found))
    }

    /// Unpack into `staging`, and return the finished folder.
    fn prepare(&self, ctx: &Context, staging: &Path) -> Result<PathBuf> {
        // Not in /tmp, which can be a small one in memory.
        let downloads = tempfile::tempdir_in("/var/tmp").context("making a folder in /var/tmp")?;
        let (archive, sha256) = self.fetch(ctx, downloads.path())?;
        let top = staging.join("new");
        fs::create_dir(&top)?;
        unpack(&fs::canonicalize(archive)?, &top)?;
        let folder = stripped(&top, self.strip)?;
        let (uid, gid) = self.ids()?;
        settle(&folder, uid, gid)?;
        fs::set_permissions(&folder, Permissions::from_mode(0o755))?;

        let note = Note {
            source: self.source.clone().unwrap_or_default(),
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
    type Handle = ArchiveHandle;

    fn name(&self) -> String {
        clean(&self.path).display().to_string()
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
        if let Some(url) = self.url() {
            let secure = url.starts_with("https://");
            if !secure && !url.starts_with("http://") || url.contains(char::is_whitespace) {
                bail!("source must be an https:// address or a file in the project");
            }
            if !secure && self.sha256.is_none() {
                bail!(
                    "anyone on the network could change an http:// download; use https://, or \
                     set sha256"
                );
            }
        }
        if let Some(sha256) = &self.sha256
            && (sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            bail!("sha256 must be 64 hexadecimal digits, got {sha256:?}");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        if ctx.secret {
            bail!(
                "every user can see the address of a download, so it must not hold a secret; \
                 put the archive in the project instead"
            );
        }
        let place = Place::find(&clean(&self.path))?;
        let current = self.current(&place)?;
        if self.ensure == Ensure::Absent {
            return Ok(match place.lstat()? {
                Some(_) => vec![Change::new("ensure", "present", "absent")],
                None => vec![],
            });
        }
        if !place.has_parent() && !ctx.may_be_supplied() {
            let parent = place.declared().parent().unwrap_or(Path::new("/"));
            bail!("parent directory {} does not exist", parent.display());
        }
        if let Err(error) = self.ids()
            && !ctx.may_be_supplied()
        {
            return Err(error);
        }

        let source = self.source.clone().unwrap_or_default();
        let mut wanted = self.sha256();
        if self.url().is_none() {
            let path = ctx.base_dir.join(&source);
            match sha256_of(&path) {
                Ok(found) => {
                    if let Some(wanted) = wanted.filter(|w| *w != found) {
                        bail!(
                            "{source} is not the archive expected: its sha256 is {found}, not \
                             {wanted}"
                        );
                    }
                    wanted = Some(found);
                }
                Err(_) if ctx.may_be_supplied() => {}
                Err(error) => return Err(error),
            }
        }

        let Current::Archive(note) = current else {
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
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        let place = Place::find(&clean(&self.path))?;
        // Beside the folder, so that moving it into place is only a rename. Others cannot
        // look into it.
        let staging = tempfile::Builder::new()
            .prefix(".caravel-")
            .tempdir_in(place.parent()?)
            .context("making a folder to unpack in")?;
        if self.ensure == Ensure::Absent {
            self.current(&place)?;
            Self::move_away(&place, staging.path())?;
        } else {
            let new = self.prepare(ctx, staging.path())?;
            // It may have changed during the download.
            self.current(&place)?;
            let old = Self::move_away(&place, staging.path())?;
            let at = place.path()?;
            if let Err(error) = fs::rename(&new, &at) {
                if let Some(old) = old {
                    fs::rename(old, &at).context("putting the old folder back")?;
                }
                return Err(error)
                    .with_context(|| format!("moving {} into place", place.declared().display()));
            }
            label_tree(place.declared())?;
        }
        staging.close().context("deleting the old files")?;
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let mut state = State::from_iter([("path".to_string(), json!(clean(&self.path)))]);
        if let Some(note) = self.note()? {
            state.insert("source".into(), json!(note.source));
            state.insert("sha256".into(), json!(note.sha256));
        }
        Ok(state)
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
