//! `caravel module`: write modules, and use those of others.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};

use crate::docs;
use crate::module::git::{self, LOCK_FILE, Lock, Pin};
use crate::module::{Module, check_module_name, check_resource_name, pages};
use crate::output;
use crate::project::{CONFIG_FILE, EXTENSION, find_base, inside, module_name, modules_of};
use crate::secrets::write_atomically;

#[derive(Subcommand)]
pub enum Command {
    /// Create a module in this project, or add a resource to one
    #[command(
        long_about = "Create a module in this project, or add a resource to one.

`caravel module new apache VirtualHost` creates modules/apache/VirtualHost.cvl with an
example to change, and lists the module in Caravel.toml. Manifests can then declare
caravel.apache.VirtualHost."
    )]
    New {
        /// The module, in small letters, such as apache
        module: String,
        /// The resource, starting with a capital, such as VirtualHost
        resource: String,
    },
    /// Use a module from a git repository
    #[command(long_about = "Use a module from a git repository.

Adds it to [dependencies] in Caravel.toml, and the commit to Caravel.lock. Commit both. Git runs
with your own keys and settings, but cannot ask for a password.")]
    Add {
        /// Address of the repository, as you would give it to `git clone`
        address: String,
        #[command(flatten)]
        version: Version,
        /// Folder of the module in the repository, if it is not at the top
        #[arg(long, value_name = "FOLDER")]
        dir: Option<PathBuf>,
        /// What to call it here, instead of the name it gives itself
        #[arg(long)]
        name: Option<String>,
    },
    /// Move modules from git to the versions in Caravel.toml
    #[command(long_about = "Move modules from git to the versions in Caravel.toml.

Run it after changing a version there, or to follow a branch. It writes the commits to
Caravel.lock.")]
    Update {
        /// Only this module
        module: Option<String>,
    },
    /// Check a module and write its documentation
    #[command(long_about = "Check a module and write its documentation.

Writes a page of Markdown for each resource to the module's docs folder. Commit these pages:
once they are pushed to a host such as GitHub, editors link to them.")]
    Build {
        /// A module listed in Caravel.toml. Defaults to the module you are in
        module: Option<String>,
    },
    /// Print the documentation of a module's resources, as Markdown
    Docs {
        /// A module listed in Caravel.toml. Defaults to the module you are in
        module: Option<String>,
    },
}

#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct Version {
    /// Tag to use, such as v1.0.0
    #[arg(long)]
    tag: Option<String>,
    /// Branch to use
    #[arg(long)]
    branch: Option<String>,
    /// Commit to use, with all of its digits
    #[arg(long, value_name = "COMMIT")]
    rev: Option<String>,
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::New { module, resource } => new(&module, &resource),
        Command::Add {
            address,
            version,
            dir,
            name,
        } => add(address, version, dir.as_deref(), name),
        Command::Update { module } => update(module.as_deref()),
        Command::Build { module } => build(&open(module)?),
        Command::Docs { module } => {
            output::data(docs::module_page(&open(module)?).as_bytes())?;
            Ok(true)
        }
    }
}

fn open(module: Option<String>) -> Result<Module> {
    let modules = modules_of(&base()?)?;
    let module = module
        .or_else(|| modules.own.clone())
        .context("say which module")?;
    modules.open(&module)
}

/// List a module in `[dependencies]`, leaving the rest of `Caravel.toml` as it is. Returns what
/// to write.
fn with_dependency(base: &Path, name: &str, source: &[(&str, &str)]) -> Result<String> {
    let text = fs::read_to_string(base.join(CONFIG_FILE))?;
    let mut document: toml_edit::DocumentMut = text.parse()?;
    let source: toml_edit::InlineTable = source.iter().copied().collect();
    document
        .entry("dependencies")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .with_context(|| format!("[dependencies] in {CONFIG_FILE} is not a table"))?
        .insert(name, toml_edit::value(source));
    Ok(document.to_string())
}

fn add(
    address: String,
    version: Version,
    dir: Option<&Path>,
    name: Option<String>,
) -> Result<bool> {
    let base = base()?;
    let modules = modules_of(&base)?;
    let (key, value, version) = match version {
        Version { tag: Some(v), .. } => ("tag", v.clone(), git::Version::Tag(v)),
        Version {
            branch: Some(v), ..
        } => ("branch", v.clone(), git::Version::Branch(v)),
        Version { rev, .. } => {
            let v = rev.context("say which version, with --tag, --branch or --rev")?;
            ("rev", v.clone(), git::Version::Rev(v))
        }
    };
    let locked = Pin::new(address, version)?.resolve()?;
    let name = match name {
        Some(name) => name,
        None => {
            let folder = locked.folder()?.canonicalize()?;
            module_name(&inside(&folder, dir.unwrap_or(Path::new("")))?)?
                .context("it does not say what it is called; choose a name with --name")?
        }
    };
    if modules.names().any(|n| n == name) {
        bail!(
            "there is a module {name} in {CONFIG_FILE} already; change its version there and run \
             `caravel module update {name}`, or choose another name with --name"
        );
    }
    let module = Module::from_git(&name, &locked, dir)?;

    let folder = dir.map(|d| d.display().to_string());
    let mut source = vec![("git", locked.pin.git.as_str()), (key, value.as_str())];
    source.extend(folder.as_deref().map(|d| ("dir", d)));
    let config = with_dependency(&base, &name, &source)?;
    let mut lock = Lock::read(&base)?;
    lock.dependencies.insert(name.clone(), locked.clone());
    lock.write(&base)?;
    write_atomically(&base.join(CONFIG_FILE), config.as_bytes())?;
    say!("added {name} {locked} to {CONFIG_FILE} and {LOCK_FILE}");
    let resources = module
        .resources
        .iter()
        .map(|r| format!("caravel.{}", r.kind.name));
    say!("use it as {}", resources.collect::<Vec<_>>().join(", "));
    Ok(true)
}

fn update(only: Option<&str>) -> Result<bool> {
    let base = base()?;
    let modules = modules_of(&base)?;
    let old = Lock::read(&base)?;
    let mut lock = old.clone();
    (lock.dependencies).retain(|name, _| modules.from_git().any(|(n, ..)| n == name));
    let mut found = false;
    for (name, pin, dir) in modules.from_git() {
        if only.is_some_and(|only| only != name) {
            continue;
        }
        found = true;
        let new = pin.clone().resolve()?;
        // Nothing is written if it does not work.
        Module::from_git(name, &new, dir)?;
        match lock.dependencies.insert(name.to_string(), new.clone()) {
            Some(before) if before == new => say!("unchanged: {name} {new}"),
            Some(before) => say!("updated: {name} {before} -> {new}"),
            None => say!("added: {name} {new}"),
        }
    }
    if let Some(only) = only.filter(|_| !found) {
        bail!("there is no module {only:?} from git in {CONFIG_FILE}");
    }
    if !found {
        say!("no modules from git in {CONFIG_FILE}");
    }
    if lock != old {
        lock.write(&base)?;
    }
    Ok(true)
}

fn build(module: &Module) -> Result<bool> {
    if let Some(origin) = &module.origin {
        let address = &origin.locked.pin.git;
        bail!("{} comes from {address}, so build it there", module.name);
    }
    let folder = module.base.join(pages::FOLDER);
    let mut pages = BTreeMap::new();
    for resource in &module.resources {
        if !docs::has_example(&resource.kind) {
            complain!(
                "{} {} has no example; end the comment above Params with one",
                output::warning(),
                resource.kind.name
            );
        }
        let page = docs::resource_page(resource);
        pages.insert(folder.join(pages::file_name(resource)), page);
    }

    // Pages that are there already, and whether this command wrote them.
    let mut old = vec![];
    if folder.is_dir() {
        for entry in fs::read_dir(&folder)? {
            let path = entry?.path();
            if path.extension().is_some_and(|e| e == "md") {
                let text =
                    fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                old.push((path, text));
            }
        }
    }
    for (path, text) in &old {
        if pages.contains_key(path) && !text.starts_with(docs::BUILT.as_bytes()) {
            bail!(
                "{} was not made by this command, so it is left alone; move it to continue",
                path.display()
            );
        }
    }

    fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
    for (path, page) in &pages {
        if old.iter().any(|(p, t)| p == path && t == page.as_bytes()) {
            say!("unchanged: {}", path.display());
        } else {
            fs::write(path, page).with_context(|| format!("writing {}", path.display()))?;
            say!("wrote {}", path.display());
        }
    }
    // Those of resources that are gone.
    for (path, text) in &old {
        if !pages.contains_key(path) && text.starts_with(docs::BUILT.as_bytes()) {
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
            say!("removed {}", path.display());
        }
    }
    Ok(true)
}

fn base() -> Result<PathBuf> {
    let here = std::env::current_dir()?;
    let base = find_base(&here).with_context(|| {
        format!("no {CONFIG_FILE} here or in a folder above; run `caravel project init` first")
    })?;
    Ok(base.to_path_buf())
}

const EXAMPLE: &str = r#"-- caravel.MODULE.RESOURCE: a resource of your own, made from other resources.
--
-- This example works as it is. Change it to do what you need, and remove the comments that
-- start with two dashes. Those with three are the documentation: your editor shows them, and
-- `caravel module build MODULE` makes a page of them.
--
-- Guide: GUIDE

--- Describe the resource here, with an example of how to use it.
---
--- ```lua
--- caravel.MODULE.RESOURCE{
---   name = "example",
--- }
--- ```
export type Params = {
  --- Describe each parameter above it. This one is required.
  name: string,
  --- A `?` makes a parameter optional. Say what it defaults to: `"hello"`.
  greeting: string?,

  -- More types you can use:
  --   port: number?,
  --   enabled: boolean?,
  --   style: ("plain" | "box")?,   one of these strings
  --   aliases: { string }?,        a list of strings
  --   page: Path?,                 a file in the project that uses this module
  --
  -- `on_change` works on every resource, so do not add it here.
}

--- What a declaration returns, for use in the manifest: `local x = caravel.MODULE.RESOURCE{...}`,
--- then `x.path`. If there is nothing to return, remove this type, the `: Returns` below and
--- the `return` at the end.
export type Returns = {
  --- Path of the file.
  path: string,
}

-- Runs each time someone declares the resource. `p` holds the parameters they set.
return function(p: Params): Returns
  -- An optional parameter is nil if it was not set, so give it its default here.
  local greeting = p.greeting or "hello"

  -- Declare any resources you need. A relative `source` or `template`, such as
  -- "templates/x.tmpl", starts at the folder this file is in.
  local file = caravel.core.File{
    path = "/tmp/" .. p.name .. ".txt",
    content = greeting .. "\n",
  }

  return { path = file.path }
end
"#;

fn new(module: &str, resource: &str) -> Result<bool> {
    check_module_name(module)?;
    check_resource_name(resource)?;
    let base = base()?;
    let listed = modules_of(&base)?;
    let new = format!("modules/{module}");
    let listed = listed.folder(module)?;
    let is_new = listed.is_none();
    let dir = listed.unwrap_or_else(|| base.join(&new));
    let path = dir.join(format!("{resource}.{EXTENSION}"));
    if path.exists() {
        bail!("{} already exists", path.display());
    }

    // Read first, so that nothing is created if it cannot be changed.
    let config = with_dependency(&base, module, &[("path", &new)])?;

    let code = EXAMPLE
        .replace("GUIDE", &format!("{}guide/modules/", docs::BOOK))
        .replace("MODULE", module)
        .replace("RESOURCE", resource);
    output::create_file(&path, code.as_bytes(), 0o666)?;
    say!("created {}", path.display());
    if is_new {
        let path = base.join(CONFIG_FILE);
        write_atomically(&path, config.as_bytes())?;
        say!("added {module} to [dependencies] in {}", path.display());
    }
    say!("use it as caravel.{module}.{resource}");
    Ok(true)
}
