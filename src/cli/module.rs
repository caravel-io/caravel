//! `caravel module`: write modules of your own.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

use crate::docs;
use crate::module::{Module, check_module_name, check_resource_name, pages};
use crate::output;
use crate::project::{CONFIG_FILE, EXTENSION, find_base, modules_of};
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
    /// Check a module and write its documentation
    #[command(long_about = "Check a module and write its documentation.

Writes a page of Markdown for each resource to the module's docs folder. Commit these pages:
once they are pushed to a host such as GitHub, editors link to them.")]
    Build {
        /// A module listed in Caravel.toml
        module: String,
    },
    /// Print the documentation of a module's resources, as Markdown
    Docs {
        /// A module listed in Caravel.toml
        module: String,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::New { module, resource } => new(&module, &resource),
        Command::Build { module } => build(&open(&module)?),
        Command::Docs { module } => {
            output::data(docs::module_page(&open(&module)?).as_bytes())?;
            Ok(true)
        }
    }
}

fn open(module: &str) -> Result<Module> {
    let modules = modules_of(&base()?)?;
    let dir = modules
        .get(module)
        .with_context(|| format!("there is no module {module:?} in {CONFIG_FILE}"))?;
    Module::open(module, dir)
}

fn build(module: &Module) -> Result<bool> {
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

  -- Declare any resources you need. A relative `source` or `template` starts at this module's
  -- folder: "templates/x.tmpl" is modules/MODULE/templates/x.tmpl.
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
    let folder = format!("modules/{module}");
    let dir = listed
        .get(module)
        .cloned()
        .unwrap_or_else(|| base.join(&folder));
    let path = dir.join(format!("{resource}.{EXTENSION}"));
    if path.exists() {
        bail!("{} already exists", path.display());
    }

    // Read first, so that nothing is created if it cannot be changed.
    let config = base.join(CONFIG_FILE);
    let mut document: toml_edit::DocumentMut = fs::read_to_string(&config)?.parse()?;
    if !listed.contains_key(module) {
        let mut source = toml_edit::InlineTable::new();
        source.insert("path", folder.into());
        document
            .entry("modules")
            .or_insert_with(toml_edit::table)
            .as_table_like_mut()
            .with_context(|| format!("[modules] in {CONFIG_FILE} is not a table"))?
            .insert(module, toml_edit::value(source));
    }

    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let code = EXAMPLE
        .replace("GUIDE", &format!("{}guide/modules/", docs::BOOK))
        .replace("MODULE", module)
        .replace("RESOURCE", resource);
    fs::File::create_new(&path)
        .and_then(|mut f| f.write_all(code.as_bytes()))
        .with_context(|| format!("writing {}", path.display()))?;
    say!("created {}", path.display());
    if !listed.contains_key(module) {
        write_atomically(&config, document.to_string().as_bytes())?;
        say!("added {module} to [modules] in {}", config.display());
    }
    say!("use it as caravel.{module}.{resource}");
    Ok(true)
}
