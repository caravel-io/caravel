//! The settings of this machine, which both `caravel apply` and the agent use.
//!
//! What belongs to a machine is set here, and what someone chooses for one command is an option.
//! There are no environment variables: nobody can see those on disk, `sudo` drops them, and a
//! service does not get them from a shell.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

use crate::engine;
use crate::module::git::{Pin, Version};
use crate::state;

/// Where the settings are, unless `--config` names another file.
pub const PATH: &str = "/etc/caravel/config.toml";

static CHOSEN: OnceLock<PathBuf> = OnceLock::new();

/// `/etc/caravel/config.toml` holds the settings of one machine. It may be missing, and so may
/// every key. Paths on this machine must be absolute. Unknown keys are errors.
///
/// `caravel --config FILE` uses another file.
///
/// The agent reads it again before every run. If it holds a mistake, nothing is applied.
///
/// ```toml
/// manifest = "manifests/role/web.cvl"
/// interval = "30m"
///
/// [source]
/// git = "https://github.com/example/my-config"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Path to the manifest to apply. With a `[source]`, this is a path in that repository, and
    /// otherwise a path on this machine. Without it, the agent changes nothing, and only reports
    /// the facts of this machine.
    pub manifest: Option<PathBuf>,
    /// How often the agent applies the manifest, such as `45s`, `30m`, `2h` or `1d`. Defaults to `30m`.
    #[serde(default, deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    interval: Option<Duration>,
    /// When the agent starts, it waits for a random time of at most this long, so that many
    /// machines do not all ask for their code at once. Defaults to `0`, which is not to wait.
    #[serde(default, deserialize_with = "time_or_none")]
    #[schemars(with = "Option<String>")]
    splay: Option<Duration>,
    /// Where the agent gets the code from; see `[source]` below.
    #[schemars(extend("x-type" = "table"))]
    pub source: Option<Source>,
    /// Folder of custom facts. Defaults to `/etc/caravel/facts.d`.
    pub facts_dir: Option<PathBuf>,
    /// This host's private key, for secrets. Defaults to `/etc/caravel/key.txt`.
    pub key_file: Option<PathBuf>,
    /// Where modules from git are downloaded to. Defaults to `/var/cache/caravel` for root, and
    /// `~/.cache/caravel` for others.
    pub cache_dir: Option<PathBuf>,
    /// Where Caravel keeps what it has to remember between runs. Defaults to `/var/lib/caravel`
    /// for root, and `~/.local/state/caravel` for others.
    pub state_dir: Option<PathBuf>,
}

/// A git repository with the code. The agent downloads the newest commit before each run, with
/// root's own git settings and SSH keys. If that fails, it applies what it downloaded last.
///
/// ```toml
/// [source]
/// git = "https://github.com/example/my-config"
/// branch = "main"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// Address of the repository, as you would give it to `git clone`.
    git: String,
    /// Branch to use. Defaults to `main`.
    branch: Option<String>,
}

impl Source {
    pub fn pin(&self) -> Result<Pin> {
        let branch = self.branch.clone().unwrap_or_else(|| "main".into());
        Pin::new(self.git.clone(), Version::Branch(branch))
    }
}

impl Config {
    pub fn interval(&self) -> Duration {
        self.interval.unwrap_or(Duration::from_secs(30 * 60))
    }

    pub fn splay(&self) -> Duration {
        self.splay.unwrap_or_default()
    }

    pub fn facts_dir(&self) -> PathBuf {
        let own = self.facts_dir.clone();
        own.unwrap_or_else(|| engine::FACTS_DIR.into())
    }
}

fn time<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Duration>, D::Error> {
    let text = String::deserialize(from)?;
    state::time(&text)
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// The same, or `0`.
fn time_or_none<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Duration>, D::Error> {
    let text = String::deserialize(from)?;
    match text.as_str() {
        "0" | "0s" | "0m" | "0min" | "0h" => Ok(Some(Duration::ZERO)),
        text => state::time(text)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// Use this file, from `--config`.
pub fn choose(path: PathBuf) {
    let _ = CHOSEN.set(path);
}

/// The file from `--config`.
pub fn chosen() -> Option<&'static Path> {
    CHOSEN.get().map(PathBuf::as_path)
}

/// The file with the settings, which may not be there.
pub fn path() -> &'static Path {
    chosen().unwrap_or(Path::new(PATH))
}

/// The settings as they are now. They are read each time, as the agent notices changes.
pub fn read() -> Result<Config> {
    match CHOSEN.get() {
        Some(path) => parse(
            path,
            &fs::read_to_string(path).with_context(|| reading(path))?,
        ),
        None => {
            let path = Path::new(PATH);
            match fs::read_to_string(path) {
                Ok(text) => parse(path, &text),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(Config::default()),
                Err(e) => Err(e).with_context(|| reading(path)),
            }
        }
    }
}

fn reading(path: &Path) -> String {
    format!("reading {}", path.display())
}

pub fn parse(path: &Path, text: &str) -> Result<Config> {
    let mut config: Config = toml::from_str(text).with_context(|| reading(path))?;
    // Nothing to apply, as when it is left out.
    config.manifest.take_if(|m| m.as_os_str().is_empty());
    let paths = [
        ("facts_dir", &config.facts_dir),
        ("key_file", &config.key_file),
        ("cache_dir", &config.cache_dir),
        ("state_dir", &config.state_dir),
    ];
    for (key, value) in paths {
        if value.as_ref().is_some_and(|p| !p.is_absolute()) {
            bail!("{}: {key} must be an absolute path", path.display());
        }
    }
    if let Some(source) = &config.source {
        source.pin().with_context(|| reading(path))?;
    }
    if let Some(manifest) = &config.manifest {
        let in_source = config.source.is_some();
        if manifest.is_absolute() == in_source {
            bail!(
                "{}: manifest must be {}",
                path.display(),
                match in_source {
                    true => "a path in the repository, without a / in front",
                    false => "an absolute path, unless there is a [source]",
                }
            );
        }
    }
    Ok(config)
}
