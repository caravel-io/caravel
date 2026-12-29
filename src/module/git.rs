//! Modules from git repositories.
//!
//! `Caravel.lock` records the commit behind each version in `Caravel.toml`, so that every host
//! runs the same code. A commit is downloaded once, and kept in a cache.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};

use super::hosted;
use crate::address::{is_commit, is_unencrypted, without_password};
use crate::command;
use crate::config;
use crate::output::write_file;
use crate::project::CONFIG_FILE;

pub const LOCK_FILE: &str = "Caravel.lock";
const TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Version {
    Tag(String),
    Branch(String),
    /// A full commit.
    Rev(String),
}

impl Version {
    /// The tag, if it is one.
    pub fn tag(&self) -> Option<&str> {
        match self {
            Self::Tag(tag) => Some(tag),
            _ => None,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Tag(name) | Self::Branch(name) => name,
            Self::Rev(commit) => short(commit),
        })
    }
}

/// The start of a commit, as people write it.
pub fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// The repository was reached, but does not have the version.
#[derive(Debug)]
pub struct Missing(String);

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A version of a repository.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    /// Address of the repository.
    pub git: String,
    #[serde(flatten)]
    pub version: Version,
}

impl Pin {
    pub fn new(git: String, version: Version) -> Result<Self> {
        match &version {
            Version::Rev(commit) if !is_commit(commit) => {
                bail!("rev must be a full commit, with all of its digits, not {commit:?}")
            }
            Version::Tag(_) | Version::Branch(_) if is_unencrypted(&git) => bail!(
                "{} is not encrypted, so someone could change what is downloaded; use https, \
                 or set rev to a full commit",
                without_password(&git, &git)
            ),
            _ => Ok(Self { git, version }),
        }
    }

    /// Ask the server which commit this is now.
    pub fn resolve(self) -> Result<Locked> {
        let (kind, name) = match &self.version {
            Version::Rev(commit) => {
                let commit = commit.to_ascii_lowercase();
                return Ok(Locked {
                    pin: self,
                    commit,
                    artifacts: BTreeMap::new(),
                });
            }
            Version::Tag(name) => ("tag", format!("refs/tags/{name}")),
            Version::Branch(name) => ("branch", format!("refs/heads/{name}")),
        };
        // An annotated tag is listed twice; this is the commit it is on.
        let peeled = format!("{name}^{{}}");
        let listed = git(
            Path::new("/"),
            &["ls-remote", "--", &self.git, &name, &peeled],
        )?;
        let find = |wanted: &str| {
            let mut lines = listed.lines().filter_map(|l| l.split_once('\t'));
            lines.find_map(|(commit, name)| (name == wanted).then(|| commit.to_string()))
        };
        let commit = find(&peeled).or_else(|| find(&name)).with_context(|| {
            let address = without_password(&self.git, &self.git);
            Missing(format!("{address} has no {kind} {}", self.version))
        })?;
        Ok(Locked {
            pin: self,
            commit,
            artifacts: BTreeMap::new(),
        })
    }
}

/// The names of all tags in a repository.
pub fn tags(address: &str) -> Result<Vec<String>> {
    let listed = git(
        Path::new("/"),
        &["ls-remote", "--tags", "--refs", "--", address],
    )?;
    let name = |line: &str| Some(line.split_once("\trefs/tags/")?.1.to_string());
    Ok(listed.lines().filter_map(name).collect())
}

/// A version, and the commit it stands for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Locked {
    #[serde(flatten)]
    pub pin: Pin,
    pub commit: String,
    /// SHA-256 of its binary for each kind of system, if it has code in Rust.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub artifacts: BTreeMap<String, String>,
}

/// Such as `v1.0.0 (3f1c2ab)`.
impl fmt::Display for Locked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pin.version {
            Version::Rev(_) => f.write_str(short(&self.commit)),
            version => write!(f, "{version} ({})", short(&self.commit)),
        }
    }
}

impl Locked {
    /// The folder with this commit, which is downloaded if it is not there yet.
    pub fn folder(&self) -> Result<PathBuf> {
        self.folder_in(&cache()?.join("modules"))
    }

    /// The same, below a folder of choice.
    pub fn folder_in(&self, cache: &Path) -> Result<PathBuf> {
        let commit = &self.commit;
        let folder = cache.join(commit);
        if folder.is_dir() {
            return Ok(folder);
        }
        // Others need not read modules from a private repository.
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(cache)
            .with_context(|| format!("creating {}", cache.display()))?;
        let new = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(cache)
            .with_context(|| format!("creating a folder in {}", cache.display()))?;
        let format = match commit.len() {
            64 => "--object-format=sha256",
            _ => "--quiet",
        };
        git(new.path(), &["init", "--quiet", "--template=", format])?;
        let address = &self.pin.git;
        git(
            new.path(),
            &["fetch", "--quiet", "--depth=1", "--", address, commit],
        )?;
        // The same files everywhere, whatever the user's own settings.
        let same = "core.autocrlf=false";
        git(
            new.path(),
            &["-c", same, "checkout", "--quiet", "--detach", commit],
        )?;
        fs::remove_dir_all(new.path().join(".git"))?;
        // A folder with the name of a commit is trusted to hold all of it, also after a power cut.
        nix::unistd::sync();
        match fs::rename(new.path(), &folder) {
            Ok(()) => drop(new.keep()),
            // Another run was first.
            Err(_) if folder.is_dir() => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", folder.display())),
        }
        Ok(folder)
    }
}

/// Where downloads are kept.
pub fn cache() -> Result<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let folder = if let Some(dir) = config::read()?.cache_dir {
        dir
    } else if Uid::effective().is_root() {
        "/var/cache/caravel".into()
    } else if let Some(dir) = set("XDG_CACHE_HOME") {
        Path::new(&dir).join("caravel")
    } else {
        let home = std::env::home_dir().context("you have no home folder for downloads")?;
        home.join(".cache/caravel")
    };
    Ok(std::path::absolute(folder)?)
}

/// Run git with the keys and settings of whoever runs Caravel. It cannot ask them anything.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut git = Command::new("git");
    git.arg("-C").arg(dir).args(args);
    git.env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    // In a git hook, these are about the repository that is being committed to.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        git.env_remove(name);
    }
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
        let own = command::git(Path::new("/"), &["config", "--get", "core.sshCommand"]);
        let own = own.ok().flatten().unwrap_or_else(|| "ssh".into());
        git.env(
            "GIT_SSH_COMMAND",
            format!("{} -o BatchMode=yes", own.trim()),
        );
    }
    let output = match command::run(&mut git, Some(TIMEOUT)) {
        Err(e)
            if (e.downcast_ref::<io::Error>())
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            bail!("getting code from a git address needs git; install it first")
        }
        output => output?,
    };
    if !output.status.success() {
        let what = args
            .iter()
            .find(|a| !a.starts_with('-') && !a.contains('='));
        bail!("git {} failed: {}", what.unwrap_or(&""), output.explain());
    }
    Ok(output.stdout)
}

/// `Caravel.lock`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    #[serde(default)]
    pub dependencies: BTreeMap<String, Entry>,
}

/// What is recorded for a module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Entry {
    Server(hosted::Locked),
    Git(Locked),
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Server(locked) => locked.fmt(f),
            Self::Git(locked) => locked.fmt(f),
        }
    }
}

impl Entry {
    /// SHA-256 of each file that it names, which must stay the same as long as the version does.
    pub fn files(&self) -> BTreeMap<String, String> {
        let program =
            |(system, sha256): (&String, &String)| (format!("binary for {system}"), sha256.clone());
        match self {
            Self::Git(locked) => locked.artifacts.iter().map(program).collect(),
            Self::Server(locked) => {
                let artifacts = locked.artifacts.iter().map(program);
                artifacts
                    .chain([("package with its code".into(), locked.sha256.clone())])
                    .collect()
            }
        }
    }

    /// Whether `new` is the same version, which then has to have the same files.
    pub fn is_same_version(&self, new: &Self) -> bool {
        match (self, new) {
            (Self::Git(old), Self::Git(new)) => old.commit == new.commit,
            (Self::Server(old), Self::Server(new)) => {
                old.tag == new.tag && old.server == new.server
            }
            _ => false,
        }
    }
}

impl Lock {
    pub fn read(base: &Path) -> Result<Self> {
        let path = base.join(LOCK_FILE);
        if !path.exists() {
            return Ok(Self::default());
        }
        let read = || -> Result<Self> { Ok(toml::from_str(&fs::read_to_string(&path)?)?) };
        read().with_context(|| format!("{}", path.display()))
    }

    pub fn write(&self, base: &Path) -> Result<()> {
        let text = format!(
            "# Written by `caravel module add` and `caravel module update`. Commit this file.\n\n{}",
            toml::to_string(self)?
        );
        write_file(&base.join(LOCK_FILE), text.as_bytes(), 0o644)
    }

    /// What is recorded for a module, which must be what `Caravel.toml` asks for.
    pub fn get(&self, name: &str, wanted: &Pin) -> Result<&Locked> {
        let run = format!("run `caravel module update {name}`");
        let locked = match self.dependencies.get(name) {
            None => bail!("{name} is not in {LOCK_FILE}; {run}"),
            Some(Entry::Server(_)) => {
                bail!(
                    "{name} is from a server in {LOCK_FILE}, but from git in {CONFIG_FILE}; {run}"
                )
            }
            Some(Entry::Git(locked)) => locked,
        };
        if locked.pin.git != wanted.git {
            bail!("{name} has another address in {CONFIG_FILE} than in {LOCK_FILE}; {run}");
        }
        if locked.pin.version != wanted.version {
            bail!(
                "{name} is {} in {CONFIG_FILE} but {} in {LOCK_FILE}; {run}",
                wanted.version,
                locked.pin.version
            );
        }
        if !is_commit(&locked.commit) {
            bail!("{LOCK_FILE} has no full commit for {name}; {run}");
        }
        Ok(locked)
    }

    /// The fingerprint of the CA of this server, if a module comes from there already.
    pub fn ca_of(&self, server: &str) -> Option<&str> {
        self.dependencies.values().find_map(|entry| match entry {
            Entry::Server(locked) if locked.server == server => Some(locked.ca.as_str()),
            _ => None,
        })
    }

    /// The same for one from a server.
    pub fn get_hosted(&self, name: &str, wanted: &hosted::Pin) -> Result<&hosted::Locked> {
        let run = format!("run `caravel module update {name}`");
        let locked = match self.dependencies.get(name) {
            None => bail!("{name} is not in {LOCK_FILE}; {run}"),
            Some(Entry::Git(_)) => {
                bail!(
                    "{name} is from git in {LOCK_FILE}, but from a server in {CONFIG_FILE}; {run}"
                )
            }
            Some(Entry::Server(locked)) => locked,
        };
        if locked.server != wanted.server {
            bail!("{name} has another server in {CONFIG_FILE} than in {LOCK_FILE}; {run}");
        }
        if locked.tag != wanted.tag {
            bail!(
                "{name} is {} in {CONFIG_FILE} but {} in {LOCK_FILE}; {run}",
                wanted.tag,
                locked.tag
            );
        }
        locked
            .check()
            .with_context(|| format!("{name} in {LOCK_FILE}"))?;
        Ok(locked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lock_file_reads_back() {
        let artifacts = BTreeMap::from([("linux-x86_64".into(), "b".repeat(64))]);
        let locked = |version| {
            Entry::Git(Locked {
                pin: Pin::new("https://example.org/x.git".into(), version).unwrap(),
                commit: "a".repeat(40),
                artifacts: artifacts.clone(),
            })
        };
        let hosted = hosted::Locked {
            server: "caravel.example.org".into(),
            ca: "3f1c-2ab9-3f1c-2ab9-3f1c-2ab9-3f1c-2ab9".into(),
            tag: "v1".into(),
            sha256: "c".repeat(64),
            artifacts: artifacts.clone(),
        };
        let lock = Lock {
            dependencies: [
                ("tag".to_string(), locked(Version::Tag("v1".into()))),
                ("branch".into(), locked(Version::Branch("main".into()))),
                ("rev".into(), locked(Version::Rev("a".repeat(40)))),
                ("hosted".into(), Entry::Server(hosted.clone())),
            ]
            .into(),
        };
        let dir = tempfile::tempdir().unwrap();
        lock.write(dir.path()).unwrap();
        let text = fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap();
        assert!(
            text.contains("[dependencies.tag]\ngit = \"https://example.org/x.git\"\ntag = \"v1\""),
            "{text}"
        );
        assert_eq!(Lock::read(dir.path()).unwrap(), lock);
        assert_eq!(lock.dependencies["tag"].to_string(), "v1 (aaaaaaa)");
        assert_eq!(lock.dependencies["rev"].to_string(), "aaaaaaa");
        assert_eq!(lock.dependencies["hosted"].to_string(), "v1 (ccccccc)");

        let pin = |server: &str, tag: &str| hosted::Pin::new(server.into(), tag.into()).unwrap();
        let right = pin("caravel.example.org", "v1");
        assert_eq!(*lock.get_hosted("hosted", &right).unwrap(), hosted);
        for (name, wrong) in [
            ("hosted", pin("other.example.org", "v1")),
            ("hosted", pin("caravel.example.org", "v2")),
            ("tag", right.clone()),
            ("new", right),
        ] {
            let error = lock.get_hosted(name, &wrong).unwrap_err().to_string();
            assert!(error.contains("caravel module update"), "{error}");
        }
    }

    #[test]
    fn passwords_are_left_out() {
        let shown = |address: &str| without_password(address, address);
        assert_eq!(shown("https://me:pw@e.org/x"), "https://e.org/x");
        assert_eq!(shown("https://token@e.org/x@y"), "https://e.org/x@y");
        for same in [
            "https://e.org/x@y",
            "ssh://git@e.org/x",
            "git@e.org:x",
            "/opt/x",
        ] {
            assert_eq!(shown(same), same);
        }
        let message = without_password(
            "cannot read https://a:b@e.org/x/info",
            "https://a:b@e.org/x",
        );
        assert_eq!(message, "cannot read https://e.org/x/info");
    }

    #[test]
    fn unsafe_or_vague_versions_are_rejected() {
        let pin = |git: &str, version| Pin::new(git.into(), version);
        assert!(pin("https://example.org/x", Version::Rev("3f1c2ab".into())).is_err());
        let error = pin("http://me:pw@example.org/x", Version::Tag("v1".into())).unwrap_err();
        assert!(
            error.to_string().starts_with("http://example.org/x is not"),
            "{error}"
        );
        assert!(pin("http://example.org/x", Version::Rev("a".repeat(40))).is_ok());
        assert!(pin("git@example.org:x.git", Version::Branch("main".into())).is_ok());
    }
}
