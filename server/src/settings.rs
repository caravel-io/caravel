//! The settings of the server, in `/etc/caravel/server.toml`.

use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_devkit::units::length;
use caravel_protocol::address::host_in_address;
use caravel_protocol::messages as protocol;
use caravel_protocol::release;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

use crate::rights::Role;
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
    caravel_devkit::units::size(&text).map_err(serde::de::Error::custom)
}

/// The web GUI has a port of its own, so that a firewall can let admins reach it, and hosts not.
///
/// ```toml
/// names = ["caravel.example.org"]
///
/// [web]
/// port = 8443
/// idle = "30m"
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
    /// How long a session lasts at most, however much it is used. Then the person has to sign in again. From `5m` to `30d`. Defaults
    /// to `12h`.
    #[serde(deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    pub session: Duration,
    /// After how long without use a session ends. A page that is left open then shows that the person was signed out. From `5m`
    /// to as long as `session`. Defaults to `1h`.
    #[serde(deserialize_with = "time")]
    #[schemars(with = "Option<String>")]
    pub idle: Duration,
    /// Signing in through a provider of your organization; see `[web.oidc]` below.
    #[schemars(extend("x-type" = "table"))]
    pub oidc: Option<Oidc>,
}

/// People can sign in to the web GUI through a provider that speaks OpenID Connect, such as Microsoft Entra ID or Okta. What
/// it says about them decides what they may do: `roles_claim`, `[web.oidc.groups]` and `[web.oidc.users]` can each give a role, and at
/// least one of them is needed. Whoever gets several has the one that may do more, and whoever gets none cannot sign in. The
/// accounts of `caravel-server admins` keep working. [The guide](../server/oidc.md) has the settings for each provider.
///
/// ```toml
/// names = ["caravel.example.org"]
///
/// [web.oidc]
/// name = "Example University"
/// issuer = "https://login.example.org"
/// client_id = "caravel"
/// client_secret_file = "/etc/caravel/oidc-secret"
///
/// [web.oidc.groups]
/// linux-admins = "admin"
/// helpdesk = "viewer"
/// ```
#[derive(Deserialize, JsonSchema, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Oidc {
    /// What the page to sign in calls the provider, such as `Example University`. Defaults to `OpenID Connect`.
    #[serde(default = "provider")]
    #[schemars(with = "Option<String>")]
    pub name: String,
    /// The address of the provider, exactly as it calls itself, also at the end: `issuer` in
    /// `<address>/.well-known/openid-configuration`. It must be `https`. The server reads all other addresses there.
    pub issuer: String,
    /// The ID that the provider gave to `caravel-server`.
    pub client_id: String,
    /// File with the secret that belongs to `client_id`. The user `caravel-server` must be able to read it, and nobody else
    /// should. The server reads it each time that it asks the provider.
    pub client_secret_file: PathBuf,
    /// All scopes to ask for. Defaults to `["openid", "profile", "email"]`. Some providers only send groups with one of their own.
    /// `openid` must be there. The server adds `offline_access` by itself if the provider lists it, to get refresh tokens.
    #[serde(default = "scopes")]
    #[schemars(with = "Option<Vec<String>>")]
    pub scopes: Vec<String>,
    /// The claim with the name that somebody gets here. Defaults to `preferred_username`, or else `email`. The name of a claim is
    /// taken as it is, and if there is none, as a path with dots, such as `realm_access.roles`.
    pub login_claim: Option<String>,
    /// The claim with the roles, as one text or a list. A role must be exactly `admin` or `viewer`; others are ignored. Without this
    /// setting, no claim gives a role by itself.
    pub roles_claim: Option<String>,
    /// The claim with the groups for `[web.oidc.groups]`, as one text or a list. Defaults to `groups`.
    #[serde(default = "groups")]
    #[schemars(with = "Option<String>")]
    pub groups_claim: String,
    /// What each group may do, as `admin` or `viewer`. Upper and lower case count.
    #[serde(default)]
    #[schemars(with = "Option<BTreeMap<String, Role>>", extend("x-type" = "table"))]
    pub groups: BTreeMap<String, Role>,
    /// What each mail address may do, as `admin` or `viewer`, for providers without groups. An address only counts if the provider says
    /// that it is verified, with the claim `email_verified`. Upper and lower case do not count.
    #[serde(default)]
    #[schemars(with = "Option<BTreeMap<String, Role>>", extend("x-type" = "table"))]
    pub users: BTreeMap<String, Role>,
    /// What the provider asks for at each sign-in: `login` for the password again, `consent` for the permissions again, or
    /// `select_account` for which account to use. Defaults to nothing, so that the provider decides.
    #[schemars(extend("x-type" = "string"))]
    pub login_prompt: Option<Prompt>,
    /// Whether the [access tokens](../server/access.md#access-tokens) of somebody pause when the provider refuses them while they are
    /// signed in, such as after their account there was disabled or their password changed. The tokens work again once they have signed in.
    /// Defaults to `false`.
    #[serde(default)]
    pub pause_tokens: bool,
    /// The access tokens of people from the provider only work if they signed in within this time, such as `30d`. Otherwise the tokens
    /// pause until they do, as they also do when the provider refuses them. At least as long as `session` in `[web]`. Not set by default, so that tokens do not depend on it.
    #[serde(default, deserialize_with = "some_time")]
    #[schemars(with = "Option<String>")]
    pub tokens_need_sign_in: Option<Duration>,
    /// The address that the provider sends people back to, which has to be registered there. Defaults to
    /// `https://<first of names>:<port>/sign-in/oidc/done`. Set it if people reach the web GUI under another address, such
    /// as through a proxy.
    pub back: Option<String>,
    /// File with the CA of the provider, as PEM, if this system does not trust it. The server then accepts no other.
    pub ca: Option<PathBuf>,
}

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Prompt {
    Login,
    Consent,
    SelectAccount,
}

impl Prompt {
    pub fn word(self) -> &'static str {
        match self {
            Self::Login => "login",
            Self::Consent => "consent",
            Self::SelectAccount => "select_account",
        }
    }
}

const HOUR: Duration = Duration::from_secs(3600);

fn provider() -> String {
    "OpenID Connect".into()
}

fn scopes() -> Vec<String> {
    ["openid", "profile", "email"].map(String::from).into()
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
            session: 12 * HOUR,
            idle: HOUR,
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

fn some_time<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Duration>, D::Error> {
    time(from).map(Some)
}

/// When a session ends, from the settings.
#[derive(Clone, Copy)]
pub struct Limits {
    /// In any case.
    pub session: Duration,
    /// Without use.
    pub idle: Duration,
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
        let mut settings: Self = toml::from_str(text)?;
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
        let (session, idle) = (web.session, web.idle);
        let least = HOUR / 12;
        if session < least || session > 30 * 24 * HOUR {
            bail!("`session` in [web] must be from 5m to 30d");
        }
        if idle < least || idle > session {
            bail!("`idle` in [web] must be from 5m to as long as `session`");
        }
        let session = settings.web.session;
        if let Some(oidc) = &mut settings.web.oidc {
            oidc.check()?;
            if oidc.tokens_need_sign_in.is_some_and(|time| time < session) {
                bail!(
                    "`tokens_need_sign_in` in [web.oidc] must be at least as long as `session` in [web]"
                );
            }
        }
        Ok(settings)
    }

    /// Where people find the web GUI.
    pub fn web_address(&self) -> String {
        let name = host_in_address(&self.names[0]);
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

impl Web {
    pub fn limits(&self) -> Limits {
        Limits {
            session: self.session,
            idle: self.idle,
        }
    }
}

impl Oidc {
    /// Check it, and write the mail addresses in lower case.
    fn check(&mut self) -> Result<()> {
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
        if self.client_id.is_empty() {
            bail!("`client_id` in [web.oidc] must not be empty");
        }
        if self.roles_claim.is_none() && self.groups.is_empty() && self.users.is_empty() {
            bail!(
                "nobody could sign in with [web.oidc]: it needs `roles_claim`, [web.oidc.groups] or [web.oidc.users]"
            );
        }
        let claims = [&self.login_claim, &self.roles_claim];
        let mut claims = claims.into_iter().flatten().chain([&self.groups_claim]);
        if claims.any(String::is_empty) {
            bail!("the name of a claim in [web.oidc] must not be empty");
        }
        let files = [Some(&self.client_secret_file), self.ca.as_ref()];
        if files.into_iter().flatten().any(|path| !path.is_absolute()) {
            bail!("`client_secret_file` and `ca` in [web.oidc] must be absolute paths");
        }
        if (self.scopes.iter()).any(|s| s.is_empty() || s.contains(odd)) {
            bail!("each of `scopes` in [web.oidc] must be one word");
        }
        if !self.scopes.iter().any(|scope| scope == "openid") {
            bail!("`scopes` in [web.oidc] must have \"openid\"");
        }
        let mut users = BTreeMap::new();
        for (address, role) in &self.users {
            let text = address.to_ascii_lowercase();
            if !text.contains('@') || text.contains(char::is_whitespace) {
                bail!("{address:?} in [web.oidc.users] is not a mail address");
            }
            if users.insert(text, *role).is_some() {
                bail!("{address:?} is twice in [web.oidc.users]");
            }
        }
        self.users = users;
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

    /// The descriptions are the reference, and nothing else would notice a default that was changed only in the code.
    #[test]
    fn the_defaults_are_what_the_reference_says() {
        let schema = schemars::schema_for!(Settings).to_value();
        let mut checked = 0;
        for (key, default) in caravel::schema::stated_defaults(&schema) {
            let oidc = "issuer = \"https://a\"\nclient_id = \"a\"\nclient_secret_file = \"/a\"\nroles_claim = \"roles\"";
            let (table, name) = key.rsplit_once('.').unwrap_or(("", &key));
            let start = match table {
                "" => "names = [\"a\"]".to_string(),
                "web.oidc" => format!("names = [\"a\"]\n[web.oidc]\n{oidc}"),
                table => format!("names = [\"a\"]\n[{table}]"),
            };
            // These depend on others: a folder in another, one of two claims, and an address made from the names.
            let others = ["modules.folder", "web.oidc.login_claim", "web.oidc.back"];
            if others.contains(&key.as_str()) {
                continue;
            }
            let plain = default.starts_with('[')
                || ["true", "false"].contains(&default.as_str())
                || default.parse::<u16>().is_ok();
            let value = match plain {
                true => default,
                false => format!("{default:?}"),
            };
            let written = Settings::parse(&format!("{start}\n{name} = {value}")).unwrap();
            let left_out = Settings::parse(&start).unwrap();
            assert_eq!(format!("{written:?}"), format!("{left_out:?}"), "{key}");
            checked += 1;
        }
        assert_eq!(checked, 15);
    }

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
        let web = |more: &str| Settings::parse(&format!("names = [\"a\"]\n[web]\n{more}"));
        let usual = web("").unwrap().web;
        assert_eq!((usual.session, usual.idle), (12 * HOUR, HOUR));
        assert!(web("session = \"5m\"\nidle = \"5m\"").is_ok());
        assert!(web("session = \"30d\"\nidle = \"30d\"").is_ok());
        for (more, why) in [
            ("session = \"31d\"", "`session` in [web] must be from 5m"),
            ("session = \"4m\"", "`session` in [web] must be from 5m"),
            ("session = \"12\"", "is not a length of time"),
            ("session = \"30m\"", "`idle` in [web] must be from 5m"),
            ("idle = \"13h\"", "`idle` in [web] must be from 5m"),
            ("idle = \"1m\"", "`idle` in [web] must be from 5m"),
        ] {
            let error = format!("{:#}", web(more).unwrap_err());
            assert!(error.contains(why), "{more}: {error}");
        }
    }

    #[test]
    fn settings_of_a_provider_are_checked() {
        let good =
            "client_id = \"c\"\nclient_secret_file = \"/s\"\nissuer = \"https://id.example/a\"";
        let oidc = |more: &str| Settings::parse(&format!("names = [\"a\"]\n[web.oidc]\n{more}"));
        let groups = format!("{good}\n[web.oidc.groups]\n\"a b\" = \"viewer\"");
        assert!(oidc(&groups).is_ok());
        assert!(oidc(&format!("{good}\nroles_claim = \"roles\"")).is_ok());
        let users = format!("{good}\n[web.oidc.users]\n\"Blackbeard@Example.org\" = \"admin\"");
        let users = oidc(&users).unwrap().web.oidc.unwrap().users;
        assert_eq!(users["blackbeard@example.org"], Role::Admin);
        let both = format!("{good}\npause_tokens = true\ntokens_need_sign_in = \"12h\"");
        let both = oidc(&groups.replace(good, &both)).unwrap().web.oidc;
        assert_eq!(both.unwrap().tokens_need_sign_in, Some(12 * HOUR));
        let with = |more: &str| groups.replace("\n[", &format!("\n{more}\n["));
        for (text, why) in [
            (good.to_string(), "nobody could sign in"),
            (groups.replace("viewer", "root"), "unknown variant `root`"),
            (
                groups.replace("https", "http"),
                "`issuer` in [web.oidc] must be",
            ),
            (
                groups.replace("/a\"", "/a?b\""),
                "`issuer` in [web.oidc] must be",
            ),
            (groups.replace("\"/s", "\"s"), "must be absolute paths"),
            (
                groups.replace("\"c\"", "\"\""),
                "`client_id` in [web.oidc] must not",
            ),
            (with("back = \"https://a/x\""), "must end with"),
            (with("scopes = [\"openid\", \"a b\"]"), "must be one word"),
            (with("scopes = [\"email\"]"), "must have \"openid\""),
            (with("roles_claim = \"\""), "name of a claim"),
            (with("login_prompt = \"none\""), "unknown variant `none`"),
            (
                with("tokens_need_sign_in = \"11h\""),
                "at least as long as `session`",
            ),
            (
                with("tokens_need_sign_in = \"30\""),
                "is not a length of time",
            ),
            (
                with("client_secret = \"x\""),
                "unknown field `client_secret`",
            ),
            (
                format!("{good}\n[web.oidc.users]\nblackbeard = \"admin\""),
                "is not a mail address",
            ),
            (
                format!("{good}\n[web.oidc.users]\n\"a@x\" = \"admin\"\n\"A@x\" = \"viewer\""),
                "is twice",
            ),
        ] {
            let error = format!("{:#}", oidc(&text).unwrap_err());
            assert!(error.contains(why), "{text}: {error}");
        }
    }
}
