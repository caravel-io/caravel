//! The settings of the server, in `/etc/caravel/server.toml`.

use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages as protocol;
use caravel_protocol::release;
use caravel_protocol::time::length;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

use crate::db::Role;
use crate::web::oidc;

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
    /// Whether commands can be run on hosts from this server. Defaults to `true`. With `false`, it cancels those that wait, and sends
    /// none. A host can refuse them too, with `orchestration` in its own settings.
    #[serde(default = "yes")]
    #[schemars(with = "Option<bool>")]
    pub orchestration: bool,
    /// How long to keep runs that changed nothing, such as `12h` or `30d`. Defaults to `30d`.
    #[serde(default = "month", deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    pub keep_unchanged: Duration,
    /// How long to keep runs that changed something, or failed. Defaults to `365d`.
    #[serde(default = "year", deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    pub keep_changes: Duration,
    /// Folder with the database, the CA and the pre-shared key. Defaults to
    /// `/var/lib/caravel-server`. The server runs as the user that owns it. It must be on a local disk, as a
    /// database on a network file system can be damaged, and the server refuses to open one there.
    /// The systemd service may only write to the default, so another needs `ReadWritePaths` there.
    #[serde(default = "state_dir")]
    #[schemars(with = "Option<PathBuf>")]
    pub state_dir: PathBuf,
    /// The modules that the server keeps; see `[modules]` below.
    #[serde(default)]
    #[schemars(with = "Option<Modules>", extend("x-type" = "table"))]
    pub modules: Modules,
    /// The web GUI; see `[web]` below.
    #[serde(default)]
    #[schemars(with = "Option<Web>", extend("x-type" = "table"))]
    pub web: Web,
}

/// The server can keep modules, for hosts to download with the certificate that they have.
///
/// ```toml
/// names = ["caravel.example.org"]
///
/// [modules]
/// folder = "/srv/caravel-modules"
/// size = "20GB"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Modules {
    /// Folder with the files of the modules. Defaults to `modules` in `state_dir`. It can be a mount, such as NFS.
    /// Another one than the default must exist and belong to the user `caravel-server`,
    /// `caravel-server modules init` makes it ready, and the systemd service needs `ReadWritePaths` for it.
    pub folder: Option<PathBuf>,
    /// The most that one binary of a module may take. Defaults to `50MB`.
    #[serde(deserialize_with = "size")]
    #[schemars(with = "Option<String>")]
    pub file_size: u64,
    /// The most that all modules may take together. Defaults to `5GB`. Whatever this says, the server keeps 1 GB of the
    /// disk free, or a twentieth of a small one.
    #[serde(deserialize_with = "size")]
    #[schemars(with = "Option<String>")]
    pub size: u64,
}

impl Default for Modules {
    fn default() -> Self {
        Self {
            folder: None,
            file_size: 50_000_000,
            size: 5_000_000_000,
        }
    }
}

fn size<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    let text = String::deserialize(from)?;
    caravel_protocol::size::parse(&text).map_err(serde::de::Error::custom)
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
    /// Signing in through a provider of your organization; see `[web.oidc]` below.
    #[schemars(extend("x-type" = "table"))]
    pub oidc: Option<Oidc>,
}

/// People can sign in to the web GUI through a provider that speaks OpenID Connect, such as Keycloak, Authentik or Entra
/// ID. Their groups there decide what they may do. The accounts of `caravel-server admins` keep working.
///
/// ```toml
/// names = ["caravel.example.org"]
///
/// [web.oidc]
/// issuer = "https://login.example.org/realms/main"
/// client = "caravel"
/// secret_file = "/etc/caravel/oidc-secret"
///
/// [web.oidc.groups]
/// linux-admins = "admin"
/// helpdesk = "viewer"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Oidc {
    /// The address of the provider, exactly as it calls itself, also at the end: `issuer` in
    /// `<address>/.well-known/openid-configuration`. It must be `https`.
    pub issuer: String,
    /// The ID that the provider gave to `caravel-server`, often called client ID.
    pub client: String,
    /// File with the secret that belongs to `client`. The user `caravel-server` must be able to read it, and nobody else
    /// should. The server reads it at each sign-in.
    pub secret_file: PathBuf,
    /// What each group may do, as `admin` or `viewer`. Upper and lower case count. Whoever is in none of them cannot sign in,
    /// and whoever is in several gets the most of them.
    #[schemars(extend("x-type" = "table"))]
    pub groups: BTreeMap<String, Role>,
    /// The claim of the ID token that has the groups. Defaults to `groups`.
    #[serde(default = "groups")]
    #[schemars(with = "Option<String>")]
    pub claim: String,
    /// More scopes to ask for than `openid`, `profile` and `email`. Some providers only send the groups with one, such as `groups`.
    #[serde(default)]
    #[schemars(with = "Option<Vec<String>>")]
    pub scopes: Vec<String>,
    /// What the page to sign in calls the provider, such as `Example University`.
    pub label: Option<String>,
    /// The address that the provider sends people back to, which has to be registered there. Defaults to
    /// `https://<first of names>:<port>/sign-in/oidc/done`. Set it if people reach the web GUI under another address, such
    /// as through a proxy.
    pub back: Option<String>,
    /// File with the CA of the provider, as PEM, if this system does not trust it. The server then accepts no other.
    pub ca: Option<PathBuf>,
}

fn groups() -> String {
    "groups".into()
}

impl Default for Web {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 9141,
            address: None,
            cert: None,
            key: None,
            oidc: None,
        }
    }
}

fn yes() -> bool {
    true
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
        if (settings.modules.folder.as_ref()).is_some_and(|folder| !folder.is_absolute()) {
            bail!("`folder` in [modules] must be an absolute path");
        }
        // The most that a host accepts.
        if settings.modules.file_size > release::LIMIT {
            bail!("`file_size` in [modules] can be 256MB at most");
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
        if let Some(oidc) = &web.oidc {
            oidc.check()?;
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

    pub fn modules_folder(&self) -> PathBuf {
        let folder = self.modules.folder.clone();
        folder.unwrap_or_else(|| self.state_dir.join("modules"))
    }

    pub fn psk(&self) -> PathBuf {
        self.state_dir.join("psk")
    }
}

impl Oidc {
    fn check(&self) -> Result<()> {
        let odd = |c: char| c.is_whitespace() || c.is_control() || "?#\"\\".contains(c);
        let back = self.back.iter().map(|back| ("back", back));
        for (key, url) in back.chain([("issuer", &self.issuer)]) {
            if !url.starts_with("https://") || url.contains(odd) {
                bail!("`{key}` in [web.oidc] must be an address with https, without `?` or `#`");
            }
        }
        if self.back.as_ref().is_some_and(|b| !b.ends_with(oidc::BACK)) {
            bail!("`back` in [web.oidc] must end with {}", oidc::BACK);
        }
        if self.client.is_empty() || self.groups.is_empty() {
            bail!("`client` and `groups` in [web.oidc] must not be empty");
        }
        let files = [Some(&self.secret_file), self.ca.as_ref()];
        if files.into_iter().flatten().any(|path| !path.is_absolute()) {
            bail!("`secret_file` and `ca` in [web.oidc] must be absolute paths");
        }
        if (self.scopes.iter()).any(|s| s.is_empty() || s.contains(odd)) {
            bail!("each of `scopes` in [web.oidc] must be one word");
        }
        Ok(())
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
            "names = [\"a\"]\n[modules]\nfolder = \"x\"",
            "names = [\"a\"]\n[modules]\nsize = \"5 apples\"",
            "names = [\"a\"]\n[modules]\nfile_size = \"1GB\"",
            "names = [\"a\"]\n[web]\nport = 9140",
            "names = [\"a\"]\n[web]\nprot = 1",
            "names = [\"a\"]\n[web]\ncert = \"/a\"",
            "names = [\"a\"]\n[web]\ncert = \"a\"\nkey = \"b\"",
        ] {
            assert!(Settings::parse(wrong).is_err(), "{wrong}");
        }
        let oidc = |more: &str, groups: &str| {
            let text = format!("names = [\"a\"]\n[web.oidc]\n{more}\n[web.oidc.groups]\n{groups}");
            Settings::parse(&text)
        };
        let good = "client = \"c\"\nsecret_file = \"/s\"\nissuer = \"https://id.example/a\"";
        assert!(oidc(good, "\"a b\" = \"viewer\"").is_ok());
        for (more, groups) in [
            (good, ""),
            (good, "a = \"root\""),
            (&good.replace("https", "http"), "a = \"admin\""),
            (&good.replace("/a\"", "/a?b\""), "a = \"admin\""),
            (&good.replace("/s", "s"), "a = \"admin\""),
            (&format!("{good}\nback = \"https://a/x\""), "a = \"admin\""),
            (&format!("{good}\nscopes = [\"a b\"]"), "a = \"admin\""),
        ] {
            assert!(oidc(more, groups).is_err(), "{more} {groups}");
        }
    }
}
