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
use caravel_protocol::messages as protocol;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

use crate::history::Limits;
use crate::module::git::{Pin, Version};
use crate::reports;
use crate::time::length;

/// Where the settings are, unless `--config` names another file.
pub const PATH: &str = "/etc/caravel/config.toml";

/// Where administrators put custom facts.
pub const FACTS_DIR: &str = "/etc/caravel/facts.d";

/// What `config.toml` starts as.
pub const STARTER: &str = r#"# Caravel configuration for this machine.
#
# This file is read by `caravel apply` and by the Caravel agent. The agent reads
# it again before every run, so changes take effect without a restart. All
# settings are optional.
#
# There are more settings than the ones below, such as the locations of custom
# facts and of the key for secrets. The full reference is at
# https://caravel-io.github.io/caravel/reference/config-toml/

# Path to the manifest to apply. This can be a local file on this machine, or a
# file in a remote git repository. For git, see
# https://caravel-io.github.io/caravel/guide/agent/#get-the-code-from-git
# manifest = "/opt/my-config/manifests/role/web.cvl"

# How often the agent applies the manifest. (Default: 30min)
# interval = "30min"

# Longest random delay before the first run after the agent starts. This keeps
# many machines from all fetching their code at the same time. (Default: 0)
# splay = "0"
"#;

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
    /// The version of Caravel that this host should have, such as `0.5.1`. If it is another one, the agent gets that version from the
    /// server in `[server]`, checks its signature, tries it, and installs it before its next run. An older version works too, down to
    /// `0.5.0`. Caravel must have been installed from a package. Without this, the agent never changes the version.
    pub version: Option<String>,
    /// Where the agent gets the code from; see `[source]` below.
    #[schemars(extend("x-type" = "table"))]
    pub source: Option<Source>,
    /// The `caravel-server` that this host reports to; see `[server]` below.
    #[schemars(extend("x-type" = "table"))]
    pub server: Option<Server>,
    /// Old versions of files, for `caravel history`; see `[history]` below.
    #[schemars(extend("x-type" = "table"))]
    history: Option<History>,
    /// Reports of earlier runs, for `caravel reports`; see `[reports]` below.
    #[schemars(extend("x-type" = "table"))]
    reports: Option<Reports>,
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
/// root's own git settings and SSH keys. If git cannot be reached, it applies what it downloaded last.
/// It also does that if git refuses the key or has no such repository, but the run then counts as failed.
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

/// Before Caravel replaces or deletes a file, it keeps the old version on this machine, for
/// `caravel history`. When this is full, the oldest are removed, and those of other users than root
/// first.
///
/// ```toml
/// [history]
/// age = "30d"
/// size = "1GB"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct History {
    /// How long to keep an old version, such as `30d`. Defaults to `90d`.
    #[serde(default, deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    age: Option<Duration>,
    /// The most disk space to use, such as `500kB`, `100MB` or `1GB`. `0` keeps nothing. Defaults to
    /// `1GB`. A file larger than a tenth of this is not kept, and nothing is when the disk is nearly full.
    #[serde(default, deserialize_with = "size")]
    #[schemars(with = "Option<String>")]
    size: Option<u64>,
}

/// Every run that may change something leaves its [report](report.md) on this machine, for `caravel reports`. The
/// oldest are removed.
///
/// ```toml
/// [reports]
/// age = "30d"
/// count = 1000
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct Reports {
    /// How long to keep a report, such as `30d`. Defaults to `90d`.
    #[serde(default, deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    age: Option<Duration>,
    /// The most reports to keep. `0` keeps none. Defaults to `5000`, which is over 100 days of an agent that runs every
    /// 30 minutes.
    count: Option<usize>,
}

impl Source {
    pub fn pin(&self) -> Result<Pin> {
        self.pin_of(self.branch.as_deref().unwrap_or("main"))
    }

    /// The same repository, at another branch.
    pub fn pin_of(&self, branch: &str) -> Result<Pin> {
        Pin::new(self.git.clone(), Version::Branch(branch.into()))
    }
}

/// The server that gets the reports of this host. `caravel agent enroll` writes this, and joins the
/// server. Without this section, nothing is sent anywhere.
///
/// ```toml
/// [server]
/// host = "caravel.example.org"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Server {
    /// Name or IP address of the server. It must be one of the `names` in its `server.toml`.
    pub host: String,
    /// Port of the server. Defaults to `9140`.
    #[serde(default = "default_port")]
    #[schemars(with = "Option<u16>")]
    pub port: u16,
    /// Whether to send the list of installed packages with each report: their names, versions and architectures. Defaults to
    /// `true`. With `false`, the server also deletes the list that it has.
    #[serde(default = "yes")]
    #[schemars(with = "Option<bool>")]
    pub package_info: bool,
    /// Whether this host runs commands that admins send from the server, as root. Defaults to `true`. The agent reads this before
    /// each command, and the server cannot change it.
    #[serde(default = "yes")]
    #[schemars(with = "Option<bool>")]
    pub orchestration: bool,
}

fn yes() -> bool {
    true
}

fn default_port() -> u16 {
    protocol::PORT
}

impl Server {
    /// Such as `caravel.example.org:9140`.
    pub fn address(&self) -> String {
        match self.host.contains(':') {
            true => format!("[{}]:{}", self.host, self.port),
            false => format!("{}:{}", self.host, self.port),
        }
    }

    /// Only a name or an address: a whole URL would end up in the wrong place.
    pub fn check(&self) -> Result<()> {
        let odd = |c: char| !c.is_ascii_alphanumeric() && !"-_.:".contains(c);
        if self.host.is_empty() || self.host.contains(odd) || self.port == 0 {
            bail!("`host` must be a name or an IP address, and `port` a number");
        }
        let colons = self.host.contains(':');
        if colons && self.host.parse::<std::net::Ipv6Addr>().is_err() {
            bail!("`host` must not hold a port; that is a setting of its own");
        }
        Ok(())
    }
}

impl Config {
    pub fn interval(&self) -> Duration {
        self.interval.unwrap_or(Duration::from_secs(30 * 60))
    }

    pub fn splay(&self) -> Duration {
        self.splay.unwrap_or_default()
    }

    pub fn history(&self) -> Limits {
        let set = self.history.clone().unwrap_or_default();
        Limits {
            age: set.age.unwrap_or(Duration::from_secs(90 * 86400)),
            size: set.size.unwrap_or(1_000_000_000),
        }
    }

    pub fn reports(&self) -> reports::Limits {
        let set = self.reports.clone().unwrap_or_default();
        reports::Limits {
            age: set.age.unwrap_or(Duration::from_secs(90 * 86400)),
            count: set.count.unwrap_or(5000),
        }
    }

    pub fn facts_dir(&self) -> PathBuf {
        let own = self.facts_dir.clone();
        own.unwrap_or_else(|| FACTS_DIR.into())
    }
}

fn time<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Duration>, D::Error> {
    let text = String::deserialize(from)?;
    length(&text).map(Some).map_err(serde::de::Error::custom)
}

/// The same, or `0`.
fn time_or_none<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Duration>, D::Error> {
    let text = String::deserialize(from)?;
    match text.as_str() {
        "0" | "0s" | "0m" | "0min" | "0h" => Ok(Some(Duration::ZERO)),
        text => length(text).map(Some).map_err(serde::de::Error::custom),
    }
}

fn size<'de, D: Deserializer<'de>>(from: D) -> Result<Option<u64>, D::Error> {
    let text = String::deserialize(from)?;
    caravel_protocol::size::parse(&text)
        .map(Some)
        .map_err(serde::de::Error::custom)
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

/// `state_dir` in settings that hold a mistake elsewhere, so that the agent can still leave a report.
pub fn state_dir_despite_mistakes() -> Option<PathBuf> {
    let text = fs::read_to_string(path()).ok()?;
    let table: toml::Table = toml::from_str(&text).ok()?;
    let dir = PathBuf::from(table.get("state_dir")?.as_str()?);
    dir.is_absolute().then_some(dir)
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
    if let Some(server) = &config.server {
        let place = || format!("reading {}: [server]", path.display());
        server.check().with_context(place)?;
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
