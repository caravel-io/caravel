//! What `caravel apply` was pointed at: a single manifest, or a directory of Caravel
//! code with a base that `require` and `source` resolve against.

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
    /// Who can read encrypted values and files; see `[secrets]` below.
    #[serde(default)]
    secrets: secrets::Config,
}

/// The `[secrets]` section of the `Caravel.toml` in `base`, or an empty one.
pub fn secrets_config(base: &Path) -> Result<secrets::Config> {
    let path = base.join(CONFIG_FILE);
    if !path.exists() {
        return Ok(secrets::Config::default());
    }
    Ok(read_config(&path)
        .with_context(|| format!("{}", path.display()))?
        .secrets)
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
        let secrets = secrets_config(&base)?;
        Ok(Self {
            base,
            entry: path,
            secrets,
        })
    }

    fn directory(base: PathBuf) -> Result<Self> {
        let config_path = base.join(CONFIG_FILE);
        let init = format!("init.{EXTENSION}");
        let config = if config_path.exists() {
            read_config(&config_path).with_context(|| format!("{}", config_path.display()))?
        } else if base.join(&init).is_file() {
            Config::default()
        } else {
            bail!(
                "{} is not a Caravel directory: it has no {CONFIG_FILE} or {init}",
                base.display()
            );
        };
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
        })
    }

    /// `path` as shown in reports and error messages.
    pub fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.base)
            .unwrap_or(path)
            .display()
            .to_string()
    }

    /// Find the file for `require(name)`: `name.cvl`, or `name/init.cvl`.
    pub fn module(&self, name: &str) -> Result<PathBuf> {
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
        match (
            self.base.join(&file).is_file(),
            self.base.join(&folder).is_file(),
        ) {
            (true, true) => bail!("require({name:?}) is ambiguous: both {file} and {folder} exist"),
            (true, false) => inside(&self.base, Path::new(&file)),
            (false, true) => inside(&self.base, Path::new(&folder)),
            (false, false) => bail!(
                "require({name:?}): no {file} or {folder} in {}",
                self.base.display()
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
