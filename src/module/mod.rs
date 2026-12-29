//! Modules: resources that are not part of Caravel, listed in `Caravel.toml`.
//!
//! A module is a folder. Every `.cvl` file in it whose name starts with a capital letter is a
//! resource: `apache/VirtualHost.cvl` is `caravel.apache.VirtualHost`. Its `Params` type and
//! the comments in it are the documentation, as doc comments are for core resources. A module with a
//! `Cargo.toml` also has resources in Rust: see [`program`].

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};

use self::git::Locked;
use self::program::Program;
use self::types::{Declared, Field, Type, Types};
use crate::address::without_password;
use crate::engine::data;
use crate::project::{self, EXTENSION};
use crate::resource::Kind;

pub mod build;
pub mod git;
pub mod hosted;
pub mod package;
pub mod pages;
pub mod program;
pub mod release;
pub mod types;

pub struct Module {
    /// Its name under `caravel`.
    pub name: String,
    /// Canonical directory it is in.
    pub base: PathBuf,
    /// Where it was downloaded from, if it was.
    pub origin: Option<Origin>,
    pub resources: Vec<LuauResource>,
    /// Its resources in Rust, if it has any.
    pub program: Option<Rc<Program>>,
}

/// Where a module was downloaded from.
pub enum Origin {
    Git {
        locked: Locked,
        /// Its folder in the repository.
        dir: PathBuf,
    },
    /// A `caravel-server`.
    Server(hosted::Locked),
}

impl Origin {
    /// The address, as people may see it.
    pub fn address(&self) -> String {
        match self {
            Self::Git { locked, .. } => without_password(&locked.pin.git, &locked.pin.git),
            Self::Server(locked) => locked.server.clone(),
        }
    }

    fn version(&self) -> String {
        match self {
            Self::Git { locked, .. } => locked.pin.version.to_string(),
            Self::Server(locked) => locked.tag.clone(),
        }
    }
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

/// The name of the project's own module of extras, which no other can have.
pub const EXTRAS: &str = "extras";
const EXTRAS_FROM: [&str; 3] = [
    "https://github.com/caravel-io/caravel-extras",
    "ssh://git@github.com/caravel-io/caravel-extras",
    "git@github.com:caravel-io/caravel-extras",
];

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
    let mut functions = data::FUNCTIONS.iter().map(|(name, ..)| *name);
    if TAKEN.contains(&name) || functions.any(|taken| taken == name) {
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
        Self::read(name, dir, None)
    }

    fn read(name: &str, dir: &Path, origin: Option<Origin>) -> Result<Self> {
        check_module_name(name)?;
        let base = dir
            .canonicalize()
            .with_context(|| format!("finding {}", dir.display()))?;
        // Also refuses a module that needs another version of Caravel.
        let own_name = project::module_name(&base)?;
        // A copy of the real one says so, for those who work on it.
        if name == EXTRAS && own_name.as_deref() != Some(EXTRAS) {
            bail!(
                "only the caravel-extras repository can be called {EXTRAS:?}; choose another name"
            );
        }
        let is_new = own_name.is_some();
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
        let program = Program::open(name, &base, origin.as_ref())?;
        // One that says it is a module may not have any yet.
        if files.is_empty() && program.is_none() && !is_new {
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
            if (program.iter()).any(|p| p.resources.iter().any(|r| r.name == resource)) {
                bail!("{resource} is there twice, in Luau and in Rust");
            }
            let code =
                fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
            let resource = LuauResource::read(&format!("{name}.{resource}"), &path, code)
                .with_context(|| format!("{}", path.display()))?;
            resources.push(resource);
        }
        Ok(Self {
            name: name.to_string(),
            base,
            origin,
            resources,
            program: program.map(Rc::new),
        })
    }

    /// The extras that Caravel was compiled with. Its folder is only a name, as nothing of it is on the disk.
    #[cfg(feature = "extras")]
    pub fn extras() -> Result<Self> {
        let base = PathBuf::from(EXTRAS);
        let mut resources = vec![];
        for (file, code) in caravel_extras::LUAU {
            let name = file.trim_end_matches(EXTENSION).trim_end_matches('.');
            let path = base.join(file);
            let resource = LuauResource::read(&format!("{EXTRAS}.{name}"), &path, code.into())
                .with_context(|| path.display().to_string())?;
            resources.push(resource);
        }
        Ok(Self {
            name: EXTRAS.into(),
            origin: None,
            resources,
            program: Some(Rc::new(Program::own(EXTRAS, &base)?)),
            base,
        })
    }

    #[cfg(not(feature = "extras"))]
    pub fn extras() -> Result<Self> {
        bail!("this Caravel was compiled without the extras")
    }

    /// Whether it is part of Caravel.
    pub fn is_built_in(&self) -> bool {
        self.name == EXTRAS && self.base == Path::new(EXTRAS)
    }

    /// Its resources, in the order of their names.
    pub fn kinds(&self) -> Vec<&Kind> {
        let rust = self.program.iter().flat_map(|p| &p.resources);
        let luau = self.resources.iter().map(|r| &r.kind);
        let mut kinds: Vec<&Kind> = luau.chain(rust.map(|r| &r.kind)).collect();
        kinds.sort_by(|a, b| a.name.cmp(&b.name));
        kinds
    }

    /// Read the module in `dir` of a repository, downloading it if need be.
    pub fn from_git(name: &str, locked: &Locked, dir: Option<&Path>) -> Result<Self> {
        let read = || -> Result<Self> {
            let address = locked
                .pin
                .git
                .trim_end_matches('/')
                .trim_end_matches(".git");
            if name == EXTRAS && !EXTRAS_FROM.contains(&address) {
                bail!(
                    "only {} can be called {EXTRAS:?}; choose another name",
                    EXTRAS_FROM[0]
                );
            }
            let dir = dir.unwrap_or(Path::new(""));
            let folder = project::inside(&locked.folder()?.canonicalize()?, dir)?;
            let origin = Some(Origin::Git {
                locked: locked.clone(),
                dir: dir.to_path_buf(),
            });
            let module = Self::read(name, &folder, origin)?;
            if module.kinds().is_empty() {
                bail!("it has no resources yet");
            }
            Ok(module)
        };
        read().with_context(|| format!("module {name} {locked}"))
    }

    /// Read a module that a server keeps, downloading it if need be.
    pub fn from_server(name: &str, locked: &hosted::Locked) -> Result<Self> {
        let read = || -> Result<Self> {
            hosted::check_name(name)?;
            let folder = locked.folder(name)?;
            let module = Self::read(name, &folder, Some(Origin::Server(locked.clone())))?;
            if module.kinds().is_empty() {
                bail!("it has no resources yet");
            }
            Ok(module)
        };
        read().with_context(|| format!("module {name} {locked}"))
    }

    /// How messages call its folder, if that is not where it is: `motd@v1.0.0`.
    pub fn label(&self) -> Option<String> {
        let origin = self.origin.as_ref()?;
        Some(format!("{}@{}", self.name, origin.version()))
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
