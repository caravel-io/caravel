//! Modules: resources that are not part of Caravel, listed in `Caravel.toml`.
//!
//! A module is a folder. Every `.cvl` file in it whose name starts with a capital letter is a
//! resource: `apache/VirtualHost.cvl` is `caravel.apache.VirtualHost`. Its `Params` type and
//! the comments in it are the documentation, as doc comments are for core resources.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};

use self::git::Locked;
use self::types::{Declared, Field, Type, Types};
use crate::project::{self, EXTENSION};
use crate::resource::Kind;

pub mod git;
pub mod pages;
pub mod types;

pub struct Module {
    /// Its name under `caravel`.
    pub name: String,
    /// Canonical directory it is in.
    pub base: PathBuf,
    /// Where it was downloaded from, if it was.
    pub origin: Option<Origin>,
    pub resources: Vec<LuauResource>,
}

pub struct Origin {
    pub locked: Locked,
    /// Its folder in the repository.
    pub dir: PathBuf,
}

/// A resource written in Luau, which declares other resources.
pub struct LuauResource {
    pub kind: Kind,
    pub params: Type,
    /// What it returns, if anything.
    pub returns: Option<Type>,
    pub path: PathBuf,
    pub code: String,
}

/// Names that a module cannot have, as they are something else under `caravel`.
const TAKEN: [&str; 3] = ["core", "secret", "encrypt"];

pub fn check_module_name(name: &str) -> Result<()> {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase())
        && (name.chars()).all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !plain {
        bail!(
            "a module's name must be small letters, digits and _, such as \"apache\", not {name:?}"
        );
    }
    if TAKEN.contains(&name) {
        bail!("a module cannot be called {name:?}, as caravel.{name} is part of Caravel");
    }
    Ok(())
}

pub fn check_resource_name(name: &str) -> Result<()> {
    let plain = name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_alphanumeric());
    if !plain {
        bail!(
            "a resource's name must be letters and digits, starting with a capital, such as \
             \"VirtualHost\", not {name:?}"
        );
    }
    Ok(())
}

impl Module {
    /// Read the module in `dir`, without running any of it.
    pub fn open(name: &str, dir: &Path) -> Result<Self> {
        check_module_name(name)?;
        let base = dir
            .canonicalize()
            .with_context(|| format!("finding {}", dir.display()))?;
        // Also refuses a module that needs another version of Caravel.
        let is_new = project::module_name(&base)?.is_some();
        let mut files = vec![];
        for entry in fs::read_dir(&base).with_context(|| format!("listing {}", base.display()))? {
            let path = entry?.path();
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if path.extension().is_some_and(|e| e == EXTENSION)
                && stem.starts_with(|c: char| c.is_ascii_uppercase())
            {
                files.push((stem.to_string(), path));
            }
        }
        // One that says it is a module may not have any yet.
        if files.is_empty() && !is_new {
            bail!(
                "{} has no resources: they are files such as VirtualHost.{EXTENSION}, starting \
                 with a capital letter",
                base.display()
            );
        }
        files.sort();
        let mut resources = vec![];
        for (resource, path) in files {
            check_resource_name(&resource)?;
            let code =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let resource = LuauResource::read(&format!("{name}.{resource}"), &path, code)
                .with_context(|| format!("{}", path.display()))?;
            resources.push(resource);
        }
        Ok(Self {
            name: name.to_string(),
            base,
            origin: None,
            resources,
        })
    }

    /// Read the module in `dir` of a repository, downloading it if need be.
    pub fn from_git(name: &str, locked: &Locked, dir: Option<&Path>) -> Result<Self> {
        let read = || -> Result<Self> {
            let dir = dir.unwrap_or(Path::new(""));
            let folder = project::inside(&locked.folder()?.canonicalize()?, dir)?;
            let origin = Some(Origin {
                locked: locked.clone(),
                dir: dir.to_path_buf(),
            });
            let module = Self::open(name, &folder)?;
            if module.resources.is_empty() {
                bail!("it has no resources yet");
            }
            Ok(Self { origin, ..module })
        };
        read().with_context(|| format!("module {name} {locked}"))
    }

    /// How messages call its folder, if that is not where it is: `motd@v1.0.0`.
    pub fn label(&self) -> Option<String> {
        let origin = self.origin.as_ref()?;
        Some(format!("{}@{}", self.name, origin.locked.pin.version))
    }
}

impl LuauResource {
    fn read(name: &str, path: &Path, code: String) -> Result<Self> {
        let types = Types::read(&code)?;
        let params = types.table("Params")?.context(
            "it needs `export type Params = { ... }`, which says what parameters it takes",
        )?;
        let returns = types.table("Returns")?;
        if params.fields.iter().any(|f| f.name == "on_change") {
            bail!("every resource has on_change already; leave it out of Params");
        }
        let changed = Field {
            name: "changed".into(),
            doc: "Whether anything it declared changed, or in check mode would change.".into(),
            kind: Type::Boolean,
        };
        let handle = |returns: &Declared| {
            let mut fields = returns.fields.clone();
            fields.push(changed.clone());
            types::schema(&returns.doc, &fields)
        };
        if let Some(returns) = &returns
            && returns.fields.iter().any(|f| f.name == "changed")
        {
            bail!("every resource has `changed` already; leave it out of Returns");
        }
        let empty = Declared {
            doc: String::new(),
            fields: vec![],
        };
        let kind = Kind::new(
            name,
            vec![],
            types::schema(&params.doc, &params.fields),
            handle(returns.as_ref().unwrap_or(&empty)),
        );
        Ok(Self {
            kind,
            params: Type::Table(params.fields),
            returns: returns.map(|r| Type::Table(r.fields)),
            path: path.to_path_buf(),
            code,
        })
    }
}
