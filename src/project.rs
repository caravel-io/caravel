//! What `caravel apply` was pointed at: a single manifest, or a directory of Caravel
//! code with a base that `require` and `source` resolve against.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use semver::{Version, VersionReq};
use serde::Deserialize;

use crate::secrets;

/// Marks the base of a Caravel directory and configures it.
pub const CONFIG_FILE: &str = "Caravel.toml";
/// Manifest file extension.
pub const EXTENSION: &str = "cvl";

/// `Caravel.toml` marks the base of a code directory. It is optional when the directory
/// has an `init.cvl`, and unknown keys are errors.
///
/// ```toml
/// entrypoint = "init.cvl"
/// caravel = ">=0.1"
///
/// [modules]
/// apache = { path = "modules/apache" }
///
/// [secrets.admins]
/// ada = "age1..."
///
/// [secrets.hosts]
/// web1 = "age1..."
/// db1 = "age1..."
///
/// [secrets.shared]
/// "data/smtp.cvl" = ["web1", "db1"]
/// ```
#[derive(Deserialize, JsonSchema, Debug, Default)]
#[serde(deny_unknown_fields)]
struct Config {
    /// Manifest to run, as a path below the base. Defaults to `init.cvl`.
    entrypoint: Option<String>,
    /// Caravel versions that can run this code, such as `">=0.1"`. A bare `"0.1"` means
    /// compatible with 0.1.
    #[serde(rename = "caravel")]
    _caravel: Option<String>,
    /// Modules to use, by name, each with the `path` of its folder. A relative path starts at
    /// the base. The module `apache` is then `caravel.apache`.
    #[serde(default)]
    #[schemars(extend("x-type" = "table of tables"))]
    modules: BTreeMap<String, ModuleSource>,
    /// Who can read encrypted values and files; see `[secrets]` below.
    #[serde(default)]
    secrets: secrets::Config,
}

/// Where a module comes from.
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
struct ModuleSource {
    path: PathBuf,
}

/// The folders of the modules that `config` lists, by name.
fn module_dirs(base: &Path, config: &Config) -> BTreeMap<String, PathBuf> {
    let dirs = config.modules.iter();
    dirs.map(|(name, source)| (name.clone(), base.join(&source.path)))
        .collect()
}

/// Every file below `dir`, in order. Leaves out what is hidden, and folders that are links.
pub fn files_below(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let context = || format!("listing {}", folder.display());
        for entry in fs::read_dir(&folder).with_context(context)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let into = if entry.file_type()?.is_dir() {
                &mut folders
            } else {
                &mut found
            };
            into.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// The base of the project that `dir` is in: the nearest folder with a `Caravel.toml`.
pub fn find_base(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|d| d.join(CONFIG_FILE).is_file())
}

/// The folders of the modules listed in the `Caravel.toml` in `base`, by name.
pub fn modules_of(base: &Path) -> Result<BTreeMap<String, PathBuf>> {
    Ok(module_dirs(base, &config_of(base)?))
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
    Ok(config_of(base)?.secrets)
}

/// The schema of `Caravel.toml`, for the reference manual.
pub fn config_schema() -> serde_json::Value {
    schemars::schema_for!(Config).to_value()
}

#[derive(Debug)]
pub struct Project {
    /// Canonical directory that relative `require` and `source` paths start from.
    pub base: PathBuf,
    /// Canonical path of the manifest to run.
    pub entry: PathBuf,
    /// From `Caravel.toml`.
    pub secrets: secrets::Config,
    /// Folders of modules by name, from `Caravel.toml`.
    pub modules: BTreeMap<String, PathBuf>,
}

impl Project {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("finding {}", path.display()))?;
        if path.is_dir() {
            return Self::directory(path);
        }
        if path.extension().is_none_or(|e| e != EXTENSION) {
            bail!("manifests must end in .{EXTENSION}: {}", path.display());
        }
        let base = path.parent().unwrap_or(Path::new("/")).to_path_buf();
        let config = config_of(&base)?;
        Ok(Self {
            modules: module_dirs(&base, &config),
            base,
            entry: path,
            secrets: config.secrets,
        })
    }

    fn directory(base: PathBuf) -> Result<Self> {
        let init = format!("init.{EXTENSION}");
        if !base.join(CONFIG_FILE).exists() && !base.join(&init).is_file() {
            bail!(
                "{} is not a Caravel directory: it has no {CONFIG_FILE} or {init}",
                base.display()
            );
        }
        let config = config_of(&base)?;
        let modules = module_dirs(&base, &config);
        let entrypoint = config.entrypoint.unwrap_or(init);
        let entry = inside(&base, Path::new(&entrypoint))
            .with_context(|| format!("entrypoint {entrypoint:?}"))?;
        if entry.extension().is_none_or(|e| e != EXTENSION) {
            bail!("entrypoint {entrypoint:?} must end in .{EXTENSION}");
        }
        Ok(Self {
            base,
            entry,
            secrets: config.secrets,
            modules,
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
    /// `name.cvl`, or `name/init.cvl`.
    pub fn required(base: &Path, name: &str) -> Result<PathBuf> {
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
            (true, false) => inside(base, Path::new(&file)),
            (false, true) => inside(base, Path::new(&folder)),
            (false, false) => bail!(
                "require({name:?}): no {file} or {folder} in {}",
                base.display()
            ),
        }
    }
}

/// Resolve a relative path that must stay below `base`, symlinks included.
fn inside(base: &Path, relative: &Path) -> Result<PathBuf> {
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
    let text = fs::read_to_string(path)?;
    // Check the version before the fields: newer code may use keys we do not know.
    let table: toml::Table = toml::from_str(&text)?;
    if let Some(wanted) = table.get("caravel") {
        let wanted = wanted
            .as_str()
            .context("caravel must be a string such as \">=0.1\"")?;
        let requirement = VersionReq::parse(wanted)
            .with_context(|| format!("invalid caravel version requirement {wanted:?}"))?;
        let ours = Version::parse(env!("CARGO_PKG_VERSION"))?;
        if !requirement.matches(&ours) {
            bail!("this code needs caravel {wanted}, but this is {ours}");
        }
    }
    Ok(toml::from_str(&text)?)
}
