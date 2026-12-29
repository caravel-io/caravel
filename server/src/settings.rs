//! The settings of the server, in `/etc/caravel/server.toml`.

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel::protocol;
use caravel::time::length;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

/// Where the settings are, unless `--config` names another file.
pub const PATH: &str = "/etc/caravel/server.toml";

/// `/etc/caravel/server.toml` holds the settings of `caravel-server`. `caravel-server init` writes
/// it. Unknown keys are errors.
///
/// The server reads it when it starts, so restart it after a change:
/// `sudo systemctl restart caravel-server`.
///
/// ```toml
/// names = ["caravel.example.org", "10.0.0.5"]
/// keep_changes = "90d"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// The names and IP addresses that hosts use to reach the server. A host accepts the server only
    /// under one of these.
    pub names: Vec<String>,
    /// Port to listen on. Defaults to `9140`.
    #[serde(default = "port")]
    #[schemars(with = "Option<u16>")]
    pub port: u16,
    /// IP address to listen on. Defaults to all addresses of this machine.
    #[schemars(with = "Option<String>")]
    pub address: Option<IpAddr>,
    /// How long to keep runs that changed nothing, such as `12h` or `30d`. Defaults to `30d`.
    #[serde(default = "month", deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    pub keep_unchanged: Duration,
    /// How long to keep runs that changed something, or failed. Defaults to `365d`.
    #[serde(default = "year", deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    pub keep_changes: Duration,
    /// Folder with the database, the CA and the pre-shared key. Defaults to
    /// `/var/lib/caravel-server`. The server runs as the user that owns it.
    /// The systemd service may only write to the default, so another needs `ReadWritePaths` there.
    #[serde(default = "state_dir")]
    #[schemars(with = "Option<PathBuf>")]
    pub state_dir: PathBuf,
    /// The web GUI; see `[web]` below.
    #[serde(default)]
    #[schemars(with = "Option<Web>", extend("x-type" = "table"))]
    pub web: Web,
}

/// The web GUI has a port of its own, so that a firewall can let admins reach it, and hosts not.
///
/// ```toml
/// names = ["caravel.example.org"]
///
/// [web]
/// port = 8443
/// cert = "/etc/caravel/web.pem"
/// key = "/etc/caravel/web.key"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Web {
    /// Whether there is a web GUI. Defaults to `true`.
    #[schemars(with = "Option<bool>")]
    pub enabled: bool,
    /// Port to listen on. Defaults to `9141`.
    #[schemars(with = "Option<u16>")]
    pub port: u16,
    /// IP address to listen on. Defaults to all addresses of this machine.
    #[schemars(with = "Option<String>")]
    pub address: Option<IpAddr>,
    /// File with a certificate that browsers trust, as PEM, followed by those between it and the
    /// root. Needs `key`. Without one, the server makes its own, and browsers warn about it. The
    /// server reads it again every hour.
    pub cert: Option<PathBuf>,
    /// File with the private key of `cert`, as PEM. The user `caravel-server` must be able to read
    /// it, and nobody else should.
    pub key: Option<PathBuf>,
}

impl Default for Web {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 9141,
            address: None,
            cert: None,
            key: None,
        }
    }
}

fn port() -> u16 {
    protocol::PORT
}

fn month() -> Duration {
    Duration::from_secs(30 * 86400)
}

fn year() -> Duration {
    Duration::from_secs(365 * 86400)
}

fn state_dir() -> PathBuf {
    "/var/lib/caravel-server".into()
}

fn time<'de, D: Deserializer<'de>>(from: D) -> Result<Duration, D::Error> {
    let text = String::deserialize(from)?;
    length(&text).map_err(serde::de::Error::custom)
}

impl Settings {
    pub fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path);
        let text = text.with_context(|| {
            let path = path.display();
            format!("reading {path}; `caravel-server init` makes it")
        })?;
        Self::parse(&text).with_context(|| format!("reading {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let settings: Self = toml::from_str(text)?;
        if settings.names.is_empty() {
            bail!("`names` must hold at least one name");
        }
        for name in &settings.names {
            check_name(name)?;
        }
        if settings.port == 0 {
            bail!("`port` must not be 0");
        }
        if !settings.state_dir.is_absolute() {
            bail!("`state_dir` must be an absolute path");
        }
        let web = &settings.web;
        if web.port == 0 || web.enabled && web.port == settings.port {
            bail!("`port` in [web] must be another one than `port`, and not 0");
        }
        if web.cert.is_some() != web.key.is_some() {
            bail!("[web] needs both `cert` and `key`, or neither");
        }
        if [&web.cert, &web.key]
            .into_iter()
            .flatten()
            .any(|p| !p.is_absolute())
        {
            bail!("`cert` and `key` must be absolute paths");
        }
        Ok(settings)
    }

    /// Where people find the web GUI.
    pub fn web_address(&self) -> String {
        let name = &self.names[0];
        let name = match name.contains(':') {
            true => format!("[{name}]"),
            false => name.clone(),
        };
        match self.web.port {
            443 => format!("https://{name}"),
            port => format!("https://{name}:{port}"),
        }
    }

    pub fn database(&self) -> PathBuf {
        self.state_dir.join("server.db")
    }

    pub fn psk(&self) -> PathBuf {
        self.state_dir.join("psk")
    }
}

/// A name that hosts can connect to, and that fits in a certificate.
pub fn check_name(name: &str) -> Result<()> {
    if name.parse::<IpAddr>().is_ok() || name == "localhost" {
        return Ok(());
    }
    match protocol::host_name(name) {
        Ok(tidy) if tidy == *name => Ok(()),
        _ => bail!(
            "{name:?} is not a name or an IP address; write a name in lower case, without a port"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_checked() {
        let settings = Settings::parse("names = [\"a.example\", \"::1\"]").unwrap();
        assert_eq!((settings.port, settings.keep_unchanged), (9140, month()));
        for wrong in [
            "",
            "names = []",
            "names = [\"https://a\"]",
            "names = [\"a:9140\"]",
            "names = [\"a\"]\nport = 0",
            "names = [\"a\"]\nprot = 1",
            "names = [\"a\"]\nkeep_changes = \"1 year\"",
            "names = [\"a\"]\nstate_dir = \"x\"",
            "names = [\"a\"]\n[web]\nport = 9140",
            "names = [\"a\"]\n[web]\nprot = 1",
            "names = [\"a\"]\n[web]\ncert = \"/a\"",
            "names = [\"a\"]\n[web]\ncert = \"a\"\nkey = \"b\"",
        ] {
            assert!(Settings::parse(wrong).is_err(), "{wrong}");
        }
    }
}
