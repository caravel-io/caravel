//! The binaries of a module in Rust that comes from git.
//!
//! No binaries are in the repository. They are files of the release that belongs to a tag,
//! one for each kind of system, with a list of their hashes. Nothing here runs one.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result, bail};

use crate::download::{TIMEOUT, check_sha256, download};
use crate::module::CONFIG_FILE;

/// The documentation.
pub const BOOK: &str = "https://caravel-io.github.io/caravel/";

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
    pub tag: String,
    /// The address of its files, with `{tag}` and `{file}`.
    place: String,
}

impl Release {
    /// The release with the binaries of a module that is called `module`, and has `place` as its
    /// `artifacts` setting. `git` is the address of its repository.
    pub fn of(
        module: Option<String>,
        place: Option<String>,
        git: &str,
        tag: Option<&str>,
    ) -> Result<Self> {
        let Some(tag) = tag else {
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
            None => usual_place(git).with_context(|| {
                format!(
                    "it does not say where its binaries are, and that only follows from the address of \
                     a repository on GitHub or GitLab; its maintainer can set `artifacts` in \
                     {CONFIG_FILE}, see {BOOK}guide/deploying-modules/"
                )
            })?,
        };
        Ok(Self {
            module,
            tag: tag.into(),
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
}

/// The hosts of git whose releases Caravel knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Forge {
    Github,
    Gitlab,
}

impl Forge {
    /// Of a repository with this [`website`]. Only its host counts, as the name of a repository can have `gitlab` in it as well.
    pub fn of(website: &str) -> Option<Self> {
        match website.split('/').nth(2)? {
            "github.com" => Some(Self::Github),
            host if host.contains("gitlab") => Some(Self::Gitlab),
            _ => None,
        }
    }

    /// Where it has the files of releases.
    fn files(self, website: &str) -> String {
        match self {
            Self::Github => format!("{website}/releases/download/{{tag}}/{{file}}"),
            Self::Gitlab => format!("{website}/-/releases/{{tag}}/downloads/{{file}}"),
        }
    }

    /// Where it shows the notes of a release.
    pub fn notes(self, website: &str, tag: &str) -> String {
        match self {
            Self::Github => format!("{website}/releases/tag/{tag}"),
            Self::Gitlab => format!("{website}/-/releases/{tag}"),
        }
    }
}

fn usual_place(remote: &str) -> Option<String> {
    let website = website(remote)?;
    Some(Forge::of(&website)?.files(&website))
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

/// The website of a repository, from the address git uses for it. Leaves out any user name and
/// password, as these end up in what editors show.
pub fn website(remote: &str) -> Option<String> {
    let (host, path) = if let Some((scheme, rest)) = remote.split_once("://") {
        if !["https", "http", "ssh", "git"].contains(&scheme) {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next()?;
        // The port of a web address is the website's own, unlike that of the others.
        if scheme.starts_with("http") {
            (host, path)
        } else {
            (host.split(':').next()?, path)
        }
    } else {
        // git@github.com:owner/name.git
        let (host, path) = remote.split_once(':')?;
        if host.contains('/') {
            return None;
        }
        (host.rsplit('@').next()?, path)
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("https://{host}/{}", encode(path)))
}

pub fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(git: &str, tag: Option<&str>, place: Option<&str>) -> Result<Release> {
        Release::of(Some("web".into()), place.map(Into::into), git, tag)
    }

    #[test]
    fn addresses_follow_from_the_repository() {
        let tag = Some("v1.0.0+x");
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
            let release = release(git, tag, None).unwrap();
            assert_eq!(release.address("web-linux-x86_64"), wanted);
        }
        for other in ["https://github.com.example.org/a/b", "/srv/web.git"] {
            assert!(release(other, tag, None).is_err(), "{other}");
        }
        let own = Some("/srv/{tag}/{file}");
        let release = release("/srv/web.git", tag, own).unwrap();
        assert_eq!(release.address("x"), "/srv/v1.0.0+x/x");
    }

    #[test]
    fn only_a_tag_has_a_release() {
        let error = release("https://github.com/a/b", None, None);
        assert!(error.err().unwrap().to_string().contains("needs a tag"));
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
