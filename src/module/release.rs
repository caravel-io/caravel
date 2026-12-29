//! The binaries of a module in Rust that comes from git.
//!
//! No binaries are in the repository. They are files of the release that belongs to a tag,
//! one for each kind of system, with a list of their hashes. `caravel module add` downloads all of them
//! once, and writes the hashes to `Caravel.lock`. A host downloads only its own binary. Nothing here
//! runs one, and nobody gets the path of one whose hash is not the one in `Caravel.lock`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};

use super::git::{Locked, Version, cache};
use super::pages::{encode, website};
use super::program::trusted;
use crate::docs::BOOK;
use crate::project::CONFIG_FILE;
use crate::resource::download::{TIMEOUT, check_sha256, download, sha256_of};

/// The most that one binary may take.
pub const LIMIT: u64 = 256 * 1024 * 1024;

/// The same for the list of hashes.
const MOST_LISTED: u64 = 1024 * 1024;

/// What the binary for a kind of system is called in a release.
pub fn file_name(module: &str, system: &str) -> String {
    format!("{module}-{system}")
}

/// What the list of hashes is called in a release.
pub fn sums_name(module: &str) -> String {
    format!("{module}-SHA256SUMS")
}

/// Refuse an `artifacts` setting that cannot be the address of every binary of every version.
pub fn check_place(place: &str) -> Result<()> {
    if !place.starts_with("https://") && !place.starts_with('/') {
        bail!("artifacts must be an https:// address or an absolute path");
    }
    for needed in ["{tag}", "{file}"] {
        if !place.contains(needed) {
            bail!("artifacts must contain {needed}, as each version has files of its own");
        }
    }
    let rest = place.replace("{tag}", "").replace("{file}", "");
    if rest.contains(|c: char| "{}".contains(c) || c.is_whitespace() || c.is_control()) {
        bail!("artifacts can only contain {{tag}} and {{file}} in braces, and no spaces");
    }
    Ok(())
}

/// The release that a version of a module is from.
pub struct Release {
    /// What the module calls itself, whatever it is called in the project.
    module: String,
    tag: String,
    /// The address of its files, with `{tag}` and `{file}`.
    place: String,
}

impl Release {
    /// The release with the binaries of a module that is called `module`, and has `place` as its
    /// `artifacts` setting.
    pub fn of(module: Option<String>, place: Option<String>, locked: &Locked) -> Result<Self> {
        let Version::Tag(tag) = &locked.pin.version else {
            bail!(
                "it has code in Rust, so it needs a tag: its binaries are in the release of a tag, and \
                 a branch or a commit has none"
            );
        };
        let module = module.with_context(|| {
            format!("it has code in Rust, so its {CONFIG_FILE} must have [module] with its name")
        })?;
        let place = match place {
            Some(place) => place,
            None => usual_place(&locked.pin.git).with_context(|| {
                format!(
                    "it does not say where its binaries are, and that only follows from the address of \
                     a repository on GitHub or GitLab; its maintainer can set `artifacts` in \
                     {CONFIG_FILE}, see {BOOK}guide/deploying-modules/"
                )
            })?,
        };
        Ok(Self {
            module,
            tag: tag.clone(),
            place,
        })
    }

    fn address(&self, file: &str) -> String {
        let tag = match self.place.starts_with('/') {
            true => self.tag.clone(),
            false => encode(&self.tag),
        };
        self.place.replace("{tag}", &tag).replace("{file}", file)
    }

    /// Get one of its files, into a folder that has nothing else in it.
    fn get(&self, file: &str, to: &Path, most: u64) -> Result<()> {
        let address = self.address(file);
        let get = || -> Result<()> {
            if !address.starts_with('/') {
                return download(&address, to, Some(most), TIMEOUT);
            }
            let meta = fs::metadata(&address).with_context(|| format!("reading {address}"))?;
            if !meta.is_file() || meta.len() > most {
                bail!("{address} is not a file of at most {most} bytes");
            }
            fs::copy(&address, to).with_context(|| format!("copying {address}"))?;
            Ok(())
        };
        get().with_context(|| format!("getting {file} of the release {}", self.tag))
    }

    /// The SHA-256 of the binary for each system, from the list in the release.
    pub fn list(&self) -> Result<BTreeMap<String, String>> {
        let new = tempfile::TempDir::new().context("making a temporary folder")?;
        let sums = sums_name(&self.module);
        let list = new.path().join(&sums);
        self.get(&sums, &list, MOST_LISTED)?;
        let text = fs::read_to_string(&list).with_context(|| format!("reading {sums}"))?;
        read_sums(&self.module, &text).with_context(|| sums.clone())
    }

    /// Download a binary into a folder that has nothing else in it. The caller compares its hash.
    pub fn get_binary(&self, system: &str, most: u64, to: &Path) -> Result<()> {
        self.get(&file_name(&self.module, system), to, most)
    }

    /// Download the binaries for all systems that are not here yet, and return the SHA-256 of each.
    pub fn artifacts(&self) -> Result<BTreeMap<String, String>> {
        let folder = folder()?;
        let artifacts = self.list()?;
        for (system, sha256) in &artifacts {
            // One that is here already need not be downloaded again.
            if sha256_of(&folder.join(sha256)).is_ok_and(|found| found == *sha256) {
                continue;
            }
            keep(&folder, sha256, |to| self.get_binary(system, LIMIT, to))
                .with_context(|| format!("the binary for {system} of the release {}", self.tag))?;
        }
        Ok(artifacts)
    }

    /// The binary for `system`, which is downloaded if it is not there yet. `base` is the folder of the
    /// module.
    pub fn program(&self, base: &Path, system: &str, sha256: &str) -> Result<PathBuf> {
        kept(base, sha256, |to| self.get_binary(system, LIMIT, to))
            .with_context(|| format!("the binary for {system} of the release {}", self.tag))
    }
}

/// The binary with this hash, which `get` downloads if it is not here yet. `base` is the folder of its module.
pub fn kept(base: &Path, sha256: &str, get: impl Fn(&Path) -> Result<()>) -> Result<PathBuf> {
    check_sha256(Some(sha256))?;
    let folder = folder()?;
    let path = folder.join(sha256);
    if path.symlink_metadata().is_ok() {
        trusted(&[base, &folder, &path])?;
        if sha256_of(&path)? == sha256 {
            return Ok(path);
        }
        // Damaged, as nobody else can write there.
    }
    keep(&folder, sha256, get)?;
    trusted(&[base, &folder, &path])?;
    Ok(path)
}

/// Download a binary, and keep it in `folder` under its hash if that is right.
fn keep(folder: &Path, sha256: &str, get: impl Fn(&Path) -> Result<()>) -> Result<()> {
    let new = new_folder(folder)?;
    let path = new.path().join("binary");
    get(&path)?;
    let found = sha256_of(&path)?;
    if !found.eq_ignore_ascii_case(sha256) {
        bail!(
            "it was replaced after its hash was written down, so it is not run: its sha256 is {found}, \
             not {sha256}"
        );
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    fs::File::open(&path)?.sync_all()?;
    let to = folder.join(sha256);
    fs::rename(&path, &to).with_context(|| format!("creating {}", to.display()))
}

/// Where GitHub and GitLab have the files of releases.
fn usual_place(remote: &str) -> Option<String> {
    let website = website(remote)?;
    let host = website.split('/').nth(2)?;
    if host == "github.com" {
        Some(format!("{website}/releases/download/{{tag}}/{{file}}"))
    } else if host.contains("gitlab") {
        Some(format!("{website}/-/releases/{{tag}}/downloads/{{file}}"))
    } else {
        None
    }
}

/// The systems and hashes in a list as `sha256sum` writes it. It comes from elsewhere, and a system
/// becomes part of an address.
pub fn read_sums(module: &str, text: &str) -> Result<BTreeMap<String, String>> {
    let mut artifacts = BTreeMap::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let read = || {
            let (sha256, file) = line.split_once("  ")?;
            check_sha256(Some(sha256)).ok()?;
            let system = file.strip_prefix(module)?.strip_prefix('-')?;
            let plain = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
            let fine = !system.is_empty() && system.chars().all(plain);
            fine.then(|| (system.to_string(), sha256.to_ascii_lowercase()))
        };
        let Some((system, sha256)) = read() else {
            bail!("a line is not the hash of a binary of {module}: {line:?}");
        };
        artifacts.insert(system, sha256);
    }
    if artifacts.is_empty() {
        bail!("it lists no binaries");
    }
    Ok(artifacts)
}

/// Where binaries are kept, each named after its hash.
fn folder() -> Result<PathBuf> {
    let folder = cache()?.join("artifacts");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .with_context(|| format!("creating {}", folder.display()))?;
    Ok(folder)
}

pub fn new_folder(folder: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".new-")
        .tempdir_in(folder)
        .with_context(|| format!("creating a folder in {}", folder.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::git::Pin;

    fn release(git: &str, version: Version, place: Option<&str>) -> Result<Release> {
        let locked = Locked {
            pin: Pin::new(git.into(), version).unwrap(),
            commit: "a".repeat(40),
            artifacts: BTreeMap::new(),
        };
        Release::of(Some("web".into()), place.map(Into::into), &locked)
    }

    #[test]
    fn addresses_follow_from_the_repository() {
        let tag = || Version::Tag("v1.0.0+x".into());
        for (git, wanted) in [
            (
                "https://token@github.com/ann/web.git",
                "https://github.com/ann/web/releases/download/v1.0.0%2Bx/web-linux-x86_64",
            ),
            (
                "git@gitlab.example.org:team/ops/web",
                "https://gitlab.example.org/team/ops/web/-/releases/v1.0.0%2Bx/downloads/web-linux-x86_64",
            ),
        ] {
            let release = release(git, tag(), None).unwrap();
            assert_eq!(release.address("web-linux-x86_64"), wanted);
        }
        for other in ["https://github.com.example.org/a/b", "/srv/web.git"] {
            assert!(release(other, tag(), None).is_err(), "{other}");
        }
        let own = Some("/srv/{tag}/{file}");
        let release = release("/srv/web.git", tag(), own).unwrap();
        assert_eq!(release.address("x"), "/srv/v1.0.0+x/x");
    }

    #[test]
    fn only_a_tag_has_a_release() {
        for version in [Version::Branch("main".into()), Version::Rev("a".repeat(40))] {
            let error = release("https://github.com/a/b", version, None);
            assert!(error.err().unwrap().to_string().contains("needs a tag"));
        }
    }

    #[test]
    fn places() {
        assert!(check_place("https://e.org/{tag}/{file}").is_ok());
        assert!(check_place("/srv/web/{tag}/{file}").is_ok());
        for bad in [
            "http://e.org/{tag}/{file}",
            "srv/{tag}/{file}",
            "https://e.org/{file}",
            "https://e.org/{tag}",
            "https://e.org/{tag}/{system}/{file}",
            "https://e.org/{tag}/{file} x",
        ] {
            assert!(check_place(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lists_of_hashes() {
        let sha = "A".repeat(64);
        let good = read_sums("web", &format!("{sha}  web-linux-x86_64\n\n")).unwrap();
        assert_eq!(good["linux-x86_64"], "a".repeat(64));
        for bad in [
            String::new(),
            "<html>".into(),
            format!("{sha}  other-linux-x86_64"),
            format!("{sha}  web-../../x"),
            format!("{sha}  web-"),
            "abc  web-linux-x86_64".to_string(),
        ] {
            assert!(read_sums("web", &bad).is_err(), "{bad}");
        }
    }
}
