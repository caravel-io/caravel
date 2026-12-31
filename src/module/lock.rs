//! `Caravel.lock` records what is behind each version in `Caravel.toml`, so that every host runs the same code.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use super::{git, hosted};
use crate::output::write_file;
use crate::project::{CONFIG_FILE, Dependency};

pub const LOCK_FILE: &str = "Caravel.lock";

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
    Git(git::Locked),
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
            (Self::Server(old), Self::Server(new)) => old.tag == new.tag && old.at() == new.at(),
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
    pub fn get(&self, name: &str, wanted: &Dependency) -> Result<&Entry> {
        let run = format!("run `caravel module update {name}`");
        let Some(entry) = self.dependencies.get(name) else {
            bail!("{name} is not in {LOCK_FILE}; {run}");
        };
        match (wanted, entry) {
            (Dependency::Git { pin, .. }, Entry::Git(locked)) => locked.fits(name, pin, &run)?,
            (Dependency::Server(pin), Entry::Server(locked)) => locked.fits(name, pin, &run)?,
            (Dependency::Git { .. }, Entry::Server(_)) => bail!(
                "{name} is from a server in {LOCK_FILE}, but from git in {CONFIG_FILE}; {run}"
            ),
            (Dependency::Server(_), Entry::Git(_)) => bail!(
                "{name} is from git in {LOCK_FILE}, but from a server in {CONFIG_FILE}; {run}"
            ),
            (Dependency::Path(path), _) => bail!("{name} is in the folder {}", path.display()),
        }
        Ok(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::git::{Locked, Version};
    use super::*;

    /// As 0.7.0 writes it. Every project has one in git.
    const WRITTEN: &str = "\
# Written by `caravel module add` and `caravel module update`. Commit this file.

[dependencies.motd]
git = \"https://example.org/motd.git\"
tag = \"v1.0.0\"
commit = \"3f1c2ab43f1c2ab43f1c2ab43f1c2ab43f1c2ab4\"

[dependencies.web]
server = \"caravel.example.org\"
tag = \"v2.1.0\"
sha256 = \"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\"

[dependencies.web.artifacts]
linux-x86_64 = \"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"
";

    #[test]
    fn the_format_of_the_file_stays() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(LOCK_FILE);
        fs::write(&file, WRITTEN).unwrap();
        let lock = Lock::read(dir.path()).unwrap();
        assert_eq!(lock.dependencies.len(), 2);
        lock.write(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), WRITTEN);
    }

    #[test]
    fn the_lock_file_reads_back() {
        let artifacts = BTreeMap::from([("linux-x86_64".into(), "b".repeat(64))]);
        let locked = |version| {
            Entry::Git(Locked {
                pin: git::Pin::new("https://example.org/x.git".into(), version).unwrap(),
                commit: "a".repeat(40),
                artifacts: artifacts.clone(),
            })
        };
        let hosted = hosted::Locked {
            server: "caravel.example.org".into(),
            port: hosted::usual_port(),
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

        let pin = |server: &str, tag: &str| {
            Dependency::Server(
                hosted::Pin::new(hosted::At::new(server.into(), None).unwrap(), tag.into())
                    .unwrap(),
            )
        };
        let right = pin("caravel.example.org", "v1");
        assert_eq!(*lock.get("hosted", &right).unwrap(), Entry::Server(hosted));
        for (name, wrong) in [
            ("hosted", pin("other.example.org", "v1")),
            ("hosted", pin("caravel.example.org", "v2")),
            ("tag", pin("caravel.example.org", "v1")),
            ("new", right),
        ] {
            let error = lock.get(name, &wrong).unwrap_err().to_string();
            assert!(error.contains("caravel module update"), "{error}");
        }
    }
}
