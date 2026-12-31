//! What `caravel apply` was pointed at: a manifest or a directory. Both may be in a project, whose
//! base is where `require` and `source` start.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::module::EXTRAS;
use caravel_protocol::module::check_module_name;
use caravel_protocol::release::check_place;
use nix::unistd::Uid;
use schemars::JsonSchema;
use semver::{Version, VersionReq};
use serde::Deserialize;

use crate::address::without_password;
use crate::config;
use crate::module::git::{self, Pin};
use crate::module::lock::Lock;
use crate::module::{Module, hosted};
use crate::secrets;

pub use caravel_protocol::module::CONFIG_FILE;
pub use caravel_protocol::package::files_below;
/// Manifest file extension.
pub const EXTENSION: &str = "cvl";

/// `Caravel.toml` marks the base of a project, where every path in it starts, also in manifests
/// further down. It may be empty. Unknown keys are errors.
///
/// ```toml
/// caravel = ">=0.2"
///
/// [dependencies]
/// apache = { path = "modules/apache" }
/// motd = { git = "https://github.com/example/caravel-motd", tag = "v1.0.0" }
///
/// [tags]
/// web = ["web*"]
///
/// [secrets.files]
/// "data/smtp.cvl" = ["mail1", "@web"]
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default)]
#[serde(deny_unknown_fields)]
struct Config {
    /// Manifest to run for the base itself, as in `caravel apply .`, as a path below it. Defaults
    /// to `init.cvl`, if there is one.
    manifest: Option<String>,
    /// Caravel versions that can run this code, such as `">=0.2"`. A bare `"0.2"` means
    /// compatible with 0.2.
    #[serde(rename = "caravel")]
    _caravel: Option<String>,
    /// The `caravel-server` of this project or module; see `[server]` below.
    #[schemars(extend("x-type" = "table"))]
    server: Option<hosted::At>,
    /// Makes this directory a module, for others to use; see `[module]` below.
    #[schemars(extend("x-type" = "table"))]
    module: Option<ModuleConfig>,
    /// Modules to use, by name; see `[dependencies]` below. The module `apache` is then
    /// `caravel.apache`.
    #[serde(default)]
    #[schemars(with = "BTreeMap<String, DependencyConfig>", extend("x-type" = "table of tables"))]
    dependencies: BTreeMap<String, Dependency>,
    /// Names for groups of hosts, each a list of short hostnames and patterns such as `"web*"`. In `[secrets.files]`,
    /// `"@web"` is the tag `web`. A tag belongs to this project only.
    #[serde(default)]
    #[schemars(extend("x-type" = "table of lists"))]
    tags: BTreeMap<String, Vec<String>>,
    /// Who can read encrypted values and files; see `[secrets]` below.
    #[serde(default)]
    #[schemars(extend("x-type" = "table"))]
    secrets: secrets::Config,
    /// Manifests to run at the end of every run, or of one that failed; see `[events]` below.
    #[serde(default)]
    #[schemars(extend("x-type" = "table"))]
    events: EventsConfig,
}

/// Manifests of the project that run after another one, in the same run and the same report, whichever manifest of
/// the project it is. Each is a list of paths below the base, and runs in that order. In these manifests,
/// `caravel.failure` is what failed, or `nil`. See [Handling failures](../guide/failures.md#for-every-manifest-of-a-project).
///
/// They do not run for `caravel apply -e`. In the `Caravel.toml` of a module, this section has no effect on the
/// projects that use the module.
///
/// ```toml
/// [events]
/// on_failure = ["manifests/handle_fail.cvl"]
/// always = ["manifests/send_report.cvl"]
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default)]
#[serde(deny_unknown_fields, default)]
pub struct EventsConfig {
    /// What to run if the run failed. A failure that a `caravel.try` with `go_on` dealt with is none.
    on_failure: Vec<String>,
    /// What to run in any case, after `on_failure`.
    always: Vec<String>,
}

/// The manifests in `[events]`, which are all there.
#[derive(Debug, Default)]
pub struct Events {
    pub on_failure: Vec<PathBuf>,
    pub always: Vec<PathBuf>,
}

impl Events {
    fn new(base: &Path, config: &EventsConfig) -> Result<Self> {
        let find = |key: &str, names: &[String]| {
            let named = names.iter().map(|name| named_manifest(base, name));
            let all: Result<Vec<_>> = named.collect();
            all.with_context(|| format!("{CONFIG_FILE}: {key} in [events]"))
        };
        Ok(Self {
            on_failure: find("on_failure", &config.on_failure)?,
            always: find("always", &config.always)?,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.all().next().is_none()
    }

    pub fn all(&self) -> impl Iterator<Item = &PathBuf> {
        self.on_failure.iter().chain(&self.always)
    }
}

/// For a module in a repository of its own. Its resources are the files beside `Caravel.toml`
/// whose names start with a capital letter. Manifests in it can use the module without listing it.
/// Projects that use the module read only this section and `caravel`.
///
/// ```toml
/// [module]
/// name = "motd"
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct ModuleConfig {
    /// Its name: `motd` is `caravel.motd` in manifests.
    name: String,
    /// Where the binaries of its releases are, if it has resources in Rust and they are not on GitHub or
    /// GitLab: an `https://` address or an absolute path, such as
    /// `"https://modules.example.org/web/{tag}/{file}"`. Caravel fills in the tag and the name of the
    /// file, and both must be there. See [Deploying your modules](../guide/deploying-modules.md).
    artifacts: Option<String>,
}

/// Each module has either a `path` or a `git` address. One from git also has exactly one of
/// `tag`, `branch` and `rev`. `Caravel.lock` records the commit that this stands for, which
/// only changes when you run `caravel module update`. Commit that file too.
///
/// ```toml
/// [dependencies]
/// apache = { path = "modules/apache" }
/// motd = { git = "https://github.com/example/caravel-motd", tag = "v1.0.0" }
/// web = { server = "caravel.example.org", tag = "v1.2.0" }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct DependencyConfig {
    /// Folder of the module. A relative path starts at the base.
    path: Option<PathBuf>,
    /// Address of the module's repository, as you would give it to `git clone`.
    git: Option<String>,
    /// Name of a `caravel-server` that keeps the module, such as `"caravel.example.org"`. Needs `tag`. The name of the
    /// module here is its name on the server.
    server: Option<String>,
    /// Port of that server. Defaults to `9140`.
    port: Option<u16>,
    /// Tag to use, such as `"v1.0.0"`.
    tag: Option<String>,
    /// Branch to use.
    branch: Option<String>,
    /// Commit to use, with all of its digits.
    rev: Option<String>,
    /// Folder of the module in the repository. Defaults to the top.
    dir: Option<PathBuf>,
}

/// Where a module comes from.
#[derive(Deserialize, Debug)]
#[serde(try_from = "DependencyConfig")]
pub enum Dependency {
    Path(PathBuf),
    Git { pin: Pin, dir: Option<PathBuf> },
    Server(hosted::Pin),
}

impl TryFrom<DependencyConfig> for Dependency {
    type Error = anyhow::Error;

    fn try_from(from: DependencyConfig) -> Result<Self> {
        if let Some(server) = from.server {
            if from.path.is_some() || from.git.is_some() || from.dir.is_some() {
                bail!("path, git and dir do not go with server");
            }
            return match (from.tag, from.branch, from.rev) {
                (Some(tag), None, None) => Ok(Self::Server(hosted::Pin::new(
                    hosted::At::new(server, from.port)?,
                    tag,
                )?)),
                _ => bail!("a module from a server needs a tag, and no branch or rev"),
            };
        }
        if from.port.is_some() {
            bail!("port goes with server");
        }
        let versions = [
            from.tag.map(git::Version::Tag),
            from.branch.map(git::Version::Branch),
            from.rev.map(git::Version::Rev),
        ];
        let mut versions = versions.into_iter().flatten();
        match (from.path, from.git, versions.next(), versions.next()) {
            (Some(path), None, None, None) if from.dir.is_none() => Ok(Self::Path(path)),
            (Some(_), None, ..) => bail!("tag, branch, rev and dir go with git, not with path"),
            (None, Some(address), Some(version), None) => Ok(Self::Git {
                pin: Pin::new(address, version)?,
                dir: from.dir,
            }),
            (None, Some(_), ..) => bail!("a module from git needs one of tag, branch and rev"),
            _ => bail!("a module needs one of path, git and server"),
        }
    }
}

/// The base of the project that a file or folder is in: the nearest folder with a
/// `Caravel.toml`, starting with the folder itself.
///
/// Anyone could leave one in a shared folder such as `/tmp`, and it decides which code runs. So
/// it must belong to root, to whoever runs Caravel, or to the owner of `from`, unless `from` is
/// its own folder.
pub fn find_base(from: &Path) -> Result<Option<PathBuf>> {
    let Some(base) = (from.ancestors()).find(|d| d.join(CONFIG_FILE).is_file()) else {
        return Ok(None);
    };
    if base != from {
        trust(&base.join(CONFIG_FILE), from)?;
    }
    Ok(Some(base.to_path_buf()))
}

/// Refuse a `Caravel.toml` of someone who has nothing to do with `from`.
fn trust(config: &Path, from: &Path) -> Result<()> {
    let owner = |path: &Path| path.symlink_metadata().map(|meta| meta.uid()).ok();
    let trusted = [Some(0), Some(Uid::effective().as_raw()), owner(from)];
    let owned = owner(config);
    if owned.is_some() && !trusted.contains(&owned) {
        bail!(
            "{} decides which code runs, but belongs to another user than {}; change its owner, or \
             remove it",
            config.display(),
            from.display()
        );
    }
    Ok(())
}

fn config_of(base: &Path) -> Result<Config> {
    let path = base.join(CONFIG_FILE);
    if !path.exists() {
        return Ok(Config::default());
    }
    read_config(&path).with_context(|| format!("{}", path.display()))
}

/// The `[secrets]` section of the `Caravel.toml` in `base`, or an empty one.
pub fn secrets_config(base: &Path) -> Result<secrets::Config> {
    let config = config_of(base)?;
    with_tags(config.secrets, config.tags)
}

/// The two tables that say together who can read a secret.
pub fn with_tags(
    secrets: secrets::Config,
    tags: BTreeMap<String, Vec<String>>,
) -> Result<secrets::Config> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    for name in tags.keys() {
        if name.is_empty() || !name.chars().all(plain) {
            bail!("the name of a tag has only letters, digits, `-`, `_` and `.`: {name:?}");
        }
    }
    Ok(secrets::Config { tags, ..secrets })
}

/// The modules that code in `base` can use.
pub fn modules_of(base: &Path) -> Result<Modules> {
    let config = config_of(base)?;
    Modules::new(base, config.module, config.dependencies)
}

/// The schema of `Caravel.toml`, for the reference manual.
pub fn config_schema() -> serde_json::Value {
    schemars::schema_for!(Config).to_value()
}

/// The modules that a project can use, which are only read, or downloaded, when opened.
#[derive(Debug)]
pub struct Modules {
    base: PathBuf,
    /// The name of the project itself, if it is a module.
    pub own: Option<String>,
    listed: BTreeMap<String, Dependency>,
}

impl Modules {
    fn new(
        base: &Path,
        module: Option<ModuleConfig>,
        listed: BTreeMap<String, Dependency>,
    ) -> Result<Self> {
        if let Some(artifacts) = module.as_ref().and_then(|m| m.artifacts.as_ref()) {
            check_place(artifacts).with_context(|| CONFIG_FILE)?;
        }
        let own = module.map(|m| m.name);
        for name in listed.keys().chain(&own) {
            check_module_name(name).with_context(|| CONFIG_FILE)?;
        }
        if let Some(name) = own.as_ref().filter(|name| listed.contains_key(*name)) {
            bail!("{CONFIG_FILE}: {name} is this module itself, so it cannot be in [dependencies]");
        }
        Ok(Self {
            base: base.to_path_buf(),
            own,
            listed,
        })
    }

    /// Those that are there without a project.
    pub fn without_project() -> Self {
        Self {
            base: PathBuf::new(),
            own: None,
            listed: BTreeMap::new(),
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        let named = self.own.iter().chain(self.listed.keys());
        named
            .map(String::as_str)
            .chain(self.has_own_extras().then_some(EXTRAS))
    }

    /// Whether `caravel.extras` is the one that Caravel was compiled with. A project can list another version.
    fn has_own_extras(&self) -> bool {
        cfg!(feature = "extras")
            && self.own.as_deref() != Some(EXTRAS)
            && !self.listed.contains_key(EXTRAS)
    }

    /// What `Caravel.toml` lists.
    pub fn listed(&self) -> impl Iterator<Item = (&str, &Dependency)> {
        self.listed.iter().map(|(name, from)| (name.as_str(), from))
    }

    /// Those from git or a server, which `Caravel.lock` has, by name.
    pub fn downloaded(&self) -> impl Iterator<Item = (&str, &Dependency)> {
        let listed = self.listed.iter().map(|(name, from)| (name.as_str(), from));
        listed.filter(|(_, from)| !matches!(from, Dependency::Path(_)))
    }

    /// The folder of a module that can be changed here; `None` if there is no such module.
    pub fn folder(&self, name: &str) -> Result<Option<PathBuf>> {
        if self.own.as_deref() == Some(name) {
            return Ok(Some(self.base.clone()));
        }
        match self.listed.get(name) {
            None => Ok(None),
            Some(Dependency::Path(path)) => Ok(Some(self.base.join(path))),
            Some(Dependency::Git { pin, .. }) => {
                let address = without_password(&pin.git, &pin.git);
                bail!("{name} comes from {address}, so change it there")
            }
            Some(Dependency::Server(pin)) => {
                bail!(
                    "{name} comes from {}, so change it where it is published from",
                    pin.at
                )
            }
        }
    }

    /// The modules in the project's own folders, by name.
    pub fn local(&self) -> impl Iterator<Item = &str> {
        self.names().filter(|name| match self.listed.get(*name) {
            None => self.own.as_deref() == Some(*name),
            Some(Dependency::Path(path)) => {
                let folder = self.base.join(path).canonicalize();
                folder.is_ok_and(|folder| folder.starts_with(&self.base))
            }
            Some(Dependency::Git { .. } | Dependency::Server(_)) => false,
        })
    }

    /// Read a module, which is downloaded first if need be.
    pub fn open(&self, name: &str) -> Result<Module> {
        if name == EXTRAS && self.has_own_extras() {
            return Module::extras();
        }
        let mut downloaded = self.downloaded();
        if let Some((_, from)) = downloaded.find(|(listed, _)| *listed == name) {
            let lock = Lock::read(&self.base)?;
            return Module::recorded(name, from, lock.get(name, from)?);
        }
        let folder = self
            .folder(name)?
            .with_context(|| format!("there is no module {name:?} in {CONFIG_FILE}"))?;
        Module::open(name, &folder).with_context(|| format!("module {name} in {CONFIG_FILE}"))
    }

    /// Whether `Caravel.lock` has what `Caravel.toml` asks for.
    pub fn check_lock(&self) -> Result<()> {
        let lock = Lock::read(&self.base)?;
        (self.downloaded()).try_for_each(|(name, from)| lock.get(name, from).map(drop))
    }
}

#[derive(Debug)]
pub struct Project {
    /// Canonical directory that relative `require` and `source` paths start from.
    pub base: PathBuf,
    /// Whether it has a `Caravel.toml`.
    pub configured: bool,
    /// Canonical path of the manifest to run. A directory need not have one.
    pub entry: Option<PathBuf>,
    /// From `Caravel.toml`.
    pub secrets: secrets::Config,
    /// The server that manages its hosts, as `Caravel.toml` has it.
    pub server: Option<hosted::At>,
    pub modules: Modules,
    /// What runs after a manifest. Empty for code that is in no file.
    pub events: Events,
}

impl Project {
    /// Open the project that a manifest or directory is in. Without a `Caravel.toml`, that is the
    /// directory, or the one with the manifest.
    pub fn open(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("finding {}", path.display()))?;
        let is_dir = path.is_dir();
        if !is_dir && path.extension().is_none_or(|e| e != EXTENSION) {
            bail!("manifests must end in .{EXTENSION}: {}", path.display());
        }
        let found = find_base(&path)?;
        let configured = found.is_some();
        let base = match found {
            Some(base) => base,
            None if is_dir => path.clone(),
            None => path.parent().unwrap_or(Path::new("/")).to_path_buf(),
        };
        let config = config_of(&base)?;
        let init = path.join(format!("init.{EXTENSION}"));
        let named = config.manifest.as_deref().filter(|_| path == base);
        let entry = if !is_dir {
            Some(path)
        } else if let Some(name) = named {
            Some(named_manifest(&base, name)?)
        } else if init.is_file() {
            Some(init)
        } else if configured {
            None
        } else {
            bail!(
                "{} has no {CONFIG_FILE} or init.{EXTENSION}; start a project with `caravel init`",
                base.display()
            );
        };
        Ok(Self {
            modules: Modules::new(&base, config.module, config.dependencies)?,
            events: Events::new(&base, &config.events)?,
            configured,
            base,
            entry,
            secrets: with_tags(config.secrets, config.tags)?,
            server: config.server,
        })
    }

    /// The project that a manifest is in, or would be if it were there, for its [`Events`].
    pub fn around(path: &Path) -> Result<Option<Self>> {
        let there = path.ancestors().find(|p| p.exists());
        let from = match there {
            // A path without a folder is in the working directory.
            None => Path::new(".").canonicalize()?,
            Some(there) => there.canonicalize()?,
        };
        let Some(base) = find_base(&from)? else {
            return Ok(None);
        };
        if from != path {
            // Nobody named this folder, which may be a shared one such as `/tmp`.
            trust(&base.join(CONFIG_FILE), &from)?;
        }
        let config = config_of(&base)?;
        Ok(Some(Self {
            modules: Modules::new(&base, config.module, config.dependencies)?,
            events: Events::new(&base, &config.events)?,
            configured: true,
            base,
            entry: None,
            secrets: with_tags(config.secrets, config.tags)?,
            server: config.server,
        }))
    }

    /// The project of the working directory, for code that is in no file. Without a `Caravel.toml`, relative
    /// paths start at the working directory.
    pub fn here() -> Result<Self> {
        let here = std::env::current_dir().and_then(|here| here.canonicalize());
        let here = here.context("finding the working directory")?;
        let found = find_base(&here)?;
        let configured = found.is_some();
        let base = found.unwrap_or(here);
        if configured {
            // Nobody named this folder, which may be a shared one such as `/tmp`.
            trust(&base.join(CONFIG_FILE), &base)?;
        }
        let config = config_of(&base)?;
        Ok(Self {
            modules: Modules::new(&base, config.module, config.dependencies)?,
            configured,
            base,
            entry: None,
            secrets: with_tags(config.secrets, config.tags)?,
            server: config.server,
            events: Events::default(),
        })
    }

    /// `path` as shown in reports and error messages.
    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.base)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    /// Find the file for `require(name)` below `base`, which is the project's or a module's:
    /// `name.cvl`, or `name/init.cvl`. `None` if there is neither.
    pub fn required(base: &Path, name: &str) -> Result<Option<PathBuf>> {
        if name.ends_with(&format!(".{EXTENSION}")) {
            bail!("leave the .{EXTENSION} off: require({name:?})");
        }
        if name.split('/').any(|part| matches!(part, "" | "." | "..")) {
            bail!(
                "require takes a path below the base directory, such as \"roles/web\", not {name:?}"
            );
        }
        let file = format!("{name}.{EXTENSION}");
        let folder = format!("{name}/init.{EXTENSION}");
        match (base.join(&file).is_file(), base.join(&folder).is_file()) {
            (true, true) => bail!("require({name:?}) is ambiguous: both {file} and {folder} exist"),
            (true, false) => inside(base, Path::new(&file)).map(Some),
            (false, true) => inside(base, Path::new(&folder)).map(Some),
            (false, false) => Ok(None),
        }
    }
}

/// The manifest that `Caravel.toml` names.
fn named_manifest(base: &Path, name: &str) -> Result<PathBuf> {
    let entry = inside(base, Path::new(name)).with_context(|| format!("manifest {name:?}"))?;
    if entry.extension().is_none_or(|e| e != EXTENSION) {
        bail!("manifest {name:?} must end in .{EXTENSION}");
    }
    Ok(entry)
}

/// Resolve a relative path that must stay below `base`, symlinks included.
pub fn inside(base: &Path, relative: &Path) -> Result<PathBuf> {
    let plain = relative
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if !plain {
        bail!("must be a path below {}", base.display());
    }
    let full = base
        .join(relative)
        .canonicalize()
        .with_context(|| format!("finding {}", base.join(relative).display()))?;
    if !full.starts_with(base) {
        bail!("{} leads outside {}", relative.display(), base.display());
    }
    Ok(full)
}

fn read_config(path: &Path) -> Result<Config> {
    let text = config::read_code(path)?;
    // Check the version before the fields: newer code may use keys we do not know.
    check_version(&toml::from_str(&text)?)?;
    Ok(toml::from_str(&text)?)
}

/// Refuse code that needs another version of Caravel.
fn check_version(table: &toml::Table) -> Result<()> {
    let Some(wanted) = table.get("caravel") else {
        return Ok(());
    };
    let wanted = wanted
        .as_str()
        .context("caravel must be a string such as \">=0.2\"")?;
    let requirement = VersionReq::parse(wanted)
        .with_context(|| format!("invalid caravel version requirement {wanted:?}"))?;
    let ours = Version::parse(env!("CARGO_PKG_VERSION"))?;
    if !requirement.matches(&ours) {
        bail!("this code needs caravel {wanted}, but this is {ours}");
    }
    Ok(())
}

/// The name that the module in `dir` gives itself, if any. The rest of its `Caravel.toml` is for
/// working on the module, apart from the version of Caravel that it needs.
pub fn module_name(dir: &Path) -> Result<Option<String>> {
    Ok(module_config(dir)?.map(|config| config.name))
}

/// Where the module in `dir` says that its binaries are.
pub fn module_programs(dir: &Path) -> Result<Option<String>> {
    Ok(module_config(dir)?.and_then(|config| config.artifacts))
}

/// The `[server]` in the `Caravel.toml` of a folder.
pub fn server_of(dir: &Path) -> Result<Option<hosted::At>> {
    let path = dir.join(CONFIG_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let read = || -> Result<Option<hosted::At>> {
        let mut table: toml::Table = toml::from_str(&fs::read_to_string(&path)?)?;
        check_version(&table)?;
        let server = table.remove("server");
        Ok(server.map(toml::Value::try_into).transpose()?)
    };
    read().with_context(|| format!("{}", path.display()))
}

fn module_config(dir: &Path) -> Result<Option<ModuleConfig>> {
    let path = dir.join(CONFIG_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let read = || -> Result<Option<ModuleConfig>> {
        let mut table: toml::Table = toml::from_str(&fs::read_to_string(&path)?)?;
        check_version(&table)?;
        let Some(module) = table.remove("module") else {
            return Ok(None);
        };
        let config: ModuleConfig = module.try_into()?;
        if let Some(artifacts) = &config.artifacts {
            check_place(artifacts)?;
        }
        Ok(Some(config))
    };
    read().with_context(|| format!("{}", path.display()))
}
