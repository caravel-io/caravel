//! `caravel module`: write modules, and use those of others.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};

use crate::docs;
use crate::module::build::{self, RELEASED, System};
use crate::module::git::{self, LOCK_FILE, Lock, Locked, Pin};
use crate::module::pages::Pages;
use crate::module::program::CARGO;
use crate::module::{EXTRAS, Module, check_module_name, check_resource_name};
use crate::output;
use crate::project::{CONFIG_FILE, EXTENSION, Modules, find_base, inside, module_name, modules_of};
use crate::secrets::write_atomically;

#[derive(Subcommand)]
pub enum Command {
    /// Write a new resource, starting from an example
    #[command(long_about = "Write a new resource, starting from an example.

`caravel module new-resource apache.VirtualHost` creates modules/apache/VirtualHost.cvl. If there
is no module apache yet, it is added to Caravel.toml. Manifests can then declare
caravel.apache.VirtualHost.

In the repository of a module, the name of the resource is enough: `caravel module new-resource
VirtualHost`.

The example is in Luau, and combines other resources. For what these cannot do, --rust starts one
in Rust.")]
    NewResource {
        /// Its name as in manifests, such as apache.VirtualHost
        #[arg(value_name = "MODULE.RESOURCE")]
        name: String,
        /// Write it in Rust
        #[arg(long)]
        rust: bool,
    },
    /// Use a module from a git repository
    #[command(long_about = "Use a module from a git repository.

Adds it to [dependencies] in Caravel.toml, and the commit to Caravel.lock. Commit both. Git runs
with your own keys and settings, but cannot ask for a password.

A module with resources in Rust needs --tag. Its binaries are downloaded from the release of that tag,
and their hashes go to Caravel.lock too. Hosts refuse a binary with another hash.")]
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
once they are pushed to a host such as GitHub, editors link to them.

Resources in Rust are compiled first, into the module's artifacts folder, for the kind of system you
are on and for those that are in the folder already. --for adds one. Only commit description.json of
that folder, which says what the resources are. Hosts get the binaries from a release of the module.

--release writes the files of a release to artifacts/release: the binaries for linux-x86_64 and
linux-aarch64, those that --for adds, and their hashes. It fails if a file that belongs in git was out
of date. The workflow of `caravel init --ci` does this for each tag.")]
    Build {
        /// A module listed in Caravel.toml. Defaults to the module you are in
        module: Option<String>,
        /// Another kind of system that its binaries in Rust should run on
        #[arg(long = "for", value_name = "SYSTEM")]
        systems: Vec<System>,
        /// Also write the files that a release of its binaries consists of
        #[arg(long)]
        release: bool,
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
        Command::NewResource { name, rust } => new_resource(&name, rust),
        Command::Add {
            address,
            version,
            dir,
            name,
        } => add(address, version, dir.as_deref(), name),
        Command::Update { module } => update(module.as_deref()),
        Command::Build {
            module,
            systems,
            release,
        } => build(module, systems, release),
        Command::Docs { module } => {
            output::data(docs::module_page(&open(module)?).as_bytes())?;
            Ok(true)
        }
    }
}

/// The modules of the project here, and the name of the one to work on.
fn named(module: Option<String>) -> Result<(Modules, String)> {
    let modules = modules_of(&base()?)?;
    let module = module
        .or_else(|| modules.own.clone())
        .context("say which module")?;
    Ok((modules, module))
}

fn open(module: Option<String>) -> Result<Module> {
    // Also outside of a project.
    if module.as_deref() == Some(EXTRAS) && find_base(&std::env::current_dir()?)?.is_none() {
        return Module::extras();
    }
    let (modules, module) = named(module)?;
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
    if modules.own.as_ref() == Some(&name) {
        bail!("{name} is this module itself");
    }
    // One from git cannot be changed here, which makes `folder` fail.
    if let Ok(Some(_)) = modules.folder(&name) {
        bail!(
            "{name} is in {CONFIG_FILE} already, with a path; delete that line to use the one from \
             git, or choose another name with --name"
        );
    }
    if modules.names().any(|n| n == name) {
        bail!(
            "there is a module {name} in {CONFIG_FILE} already; change its version there and run \
             `caravel module update {name}`, or choose another name with --name"
        );
    }
    let module = Module::from_git(&name, &locked, dir)?;
    let locked = with_programs(locked, &module)?;

    let folder = dir.map(|d| d.display().to_string());
    let mut source = vec![("git", locked.pin.git.as_str()), (key, value.as_str())];
    source.extend(folder.as_deref().map(|d| ("dir", d)));
    let config = with_dependency(&base, &name, &source)?;
    let mut lock = Lock::read(&base)?;
    lock.dependencies.insert(name.clone(), locked.clone());
    lock.write(&base)?;
    write_atomically(&base.join(CONFIG_FILE), config.as_bytes())?;
    say!("added {name} {locked} to {CONFIG_FILE} and {LOCK_FILE}");
    if !locked.artifacts.is_empty() {
        let systems: Vec<&str> = locked.artifacts.keys().map(String::as_str).collect();
        say!("it has binaries for {}", systems.join(" and "));
    }
    let resources = (module.kinds().into_iter()).map(|kind| format!("caravel.{}", kind.name));
    say!("use it as {}", resources.collect::<Vec<_>>().join(", "));
    Ok(true)
}

/// Add the hashes of the binaries in the module's release, if it has any.
fn with_programs(locked: Locked, module: &Module) -> Result<Locked> {
    let artifacts = match &module.program {
        Some(program) => program
            .fetch()
            .with_context(|| format!("module {locked}"))?,
        None => return Ok(locked),
    };
    Ok(Locked {
        artifacts,
        ..locked
    })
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
        let module = Module::from_git(name, &new, dir)?;
        let new = with_programs(new, &module)?;
        // The files of a release can be replaced, unlike a commit.
        if let Some(before) = lock
            .dependencies
            .get(name)
            .filter(|b| b.commit == new.commit)
        {
            for (system, sha256) in &before.artifacts {
                if new.artifacts.get(system) != Some(sha256) {
                    bail!(
                        "the release of {name} {new} has another binary for {system} than when it was \
                         added, or none; its maintainer should publish a new version instead. To accept \
                         it, delete {name} from {LOCK_FILE} and run this again"
                    );
                }
            }
        }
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

fn build(module: Option<String>, mut systems: Vec<System>, release: bool) -> Result<bool> {
    let (modules, name) = named(module)?;
    let mut changed = vec![];
    if release {
        systems.extend(RELEASED);
    }
    // Not for one from git, which `open` can read.
    if let Ok(Some(folder)) = modules.folder(&name) {
        if release && !folder.join(CARGO).is_file() {
            bail!("{name} has no code in Rust, so a tag is all that a release of it needs");
        }
        // It is part of the names of the files, and hosts know no other.
        if release && module_name(&folder)?.as_ref() != Some(&name) {
            bail!("a release needs [module] with name = \"{name}\" in the module's {CONFIG_FILE}");
        }
        changed = build::build(&name, &folder, &systems)?;
    }
    let module = &modules.open(&name)?;
    if module.is_built_in() {
        bail!("{name} is part of Caravel, so there is nothing to build");
    }
    if let Some(origin) = &module.origin {
        let address = &origin.locked.pin.git;
        bail!("{} comes from {address}, so build it there", module.name);
    }
    let rust: Vec<&str> = (module.program.iter())
        .flat_map(|p| p.resources.iter().map(|r| r.kind.name.as_str()))
        .collect();
    for kind in module.kinds() {
        let (warning, name) = (output::warning(), &kind.name);
        let in_rust = rust.contains(&name.as_str());
        if docs::examples(kind).is_empty() {
            let place = if in_rust { "its struct" } else { "Params" };
            complain!("{warning} {name} has no example; end the comment above {place} with one");
        }
        let silent = docs::unexplained(kind);
        if in_rust && !silent.is_empty() {
            let silent = silent.join(", ");
            complain!("{warning} {name} does not explain {silent}; write a /// comment above each");
        }
    }
    let Pages {
        folder,
        wanted,
        found,
    } = Pages::of(module)?;
    for (path, text) in &found {
        if wanted.contains_key(path) && !Pages::is_built(text) {
            bail!(
                "{} was not made by this command, so it is left alone; move it to continue",
                output::shown(path)
            );
        }
    }

    fs::create_dir_all(&folder).with_context(|| format!("creating {}", output::shown(&folder)))?;
    for (path, page) in &wanted {
        if found.get(path).is_some_and(|text| text == page.as_bytes()) {
            say!("unchanged: {}", output::shown(path));
        } else {
            fs::write(path, page).with_context(|| format!("writing {}", output::shown(path)))?;
            say!("wrote {}", output::shown(path));
            changed.push(path.clone());
        }
    }
    // Those of resources that are gone.
    for (path, text) in &found {
        if !wanted.contains_key(path) && Pages::is_built(text) {
            fs::remove_file(path).with_context(|| format!("removing {}", output::shown(path)))?;
            say!("removed {}", output::shown(path));
            changed.push(path.clone());
        }
    }
    if release {
        if !changed.is_empty() {
            let changed = changed.iter().map(|p| output::shown(p).to_string());
            bail!(
                "out of date until now: {}; commit that, and give the tag to that commit",
                changed.collect::<Vec<_>>().join(", ")
            );
        }
        build::release(&name, &module.base, &systems)?;
    }
    Ok(true)
}

fn base() -> Result<PathBuf> {
    let here = std::env::current_dir()?;
    find_base(&here)?.with_context(|| {
        format!("no {CONFIG_FILE} here or in a folder above; run `caravel init` first")
    })
}

/// What `new-resource --rust` starts from.
const RUST_CARGO: &str = include_str!("starter/Cargo.toml.txt");
const RUST_MAIN: &str = include_str!("starter/main.rs.txt");
const RUST_RESOURCE: &str = include_str!("starter/resource.rs.txt");

/// What `new-resource` starts from without that.
const EXAMPLE: &str = include_str!("starter/resource.cvl.txt");

/// What Rust and `caravel module build` make, apart from the text that belongs in git.
const IGNORED: &str = "/target\n/artifacts/*\n!/artifacts/description.json\n";

fn new_resource(name: &str, rust: bool) -> Result<bool> {
    let base = base()?;
    let listed = modules_of(&base)?;
    let name = name.strip_prefix("caravel.").unwrap_or(name);
    let (module, resource) = match (name.split_once('.'), listed.own.as_deref()) {
        (Some(both), _) => both,
        (None, Some(own)) => (own, name),
        (None, None) => bail!("say which module it is for, as in apache.VirtualHost"),
    };
    check_module_name(module)?;
    check_resource_name(resource)?;
    let new = format!("modules/{module}");
    let listed = listed.folder(module)?;
    let is_new = listed.is_none();
    let dir = listed.unwrap_or_else(|| base.join(&new));
    let guide = docs::guide_to_modules(rust);
    let fill = |text: &str| docs::starter(text, module, resource, &guide);
    let mut files = vec![];
    let mut to_add = None;
    if rust {
        let file = snake_case(resource);
        let fill = |text: &str| fill(&text.replace("FILE", &file));
        files.push((format!("src/{file}.rs"), fill(RUST_RESOURCE)));
        if dir.join(CARGO).exists() {
            to_add = Some(format!(
                "add `mod {file};` and `.resource::<{file}::{resource}>()` to {}",
                output::shown(&dir.join("src/main.rs"))
            ));
        } else {
            let (version, _) = caravel_devkit::VERSION.rsplit_once('.').unwrap_or_default();
            files.push((CARGO.into(), fill(&RUST_CARGO.replace("KIT", version))));
            files.push(("src/main.rs".into(), fill(RUST_MAIN)));
            if !dir.join(".gitignore").exists() {
                files.push((".gitignore".into(), IGNORED.into()));
            } else {
                to_add = Some(format!(
                    "add these lines to {}:\n{}",
                    output::shown(&dir.join(".gitignore")),
                    IGNORED.trim_end()
                ));
            }
        }
    } else {
        files.push((format!("{resource}.{EXTENSION}"), fill(EXAMPLE)));
    }
    for other in [
        format!("{resource}.{EXTENSION}"),
        format!("src/{}.rs", snake_case(resource)),
    ] {
        if dir.join(&other).exists() {
            bail!("{} already exists", output::shown(&dir.join(other)));
        }
    }
    for (path, _) in &files {
        if dir.join(path).exists() {
            bail!("{} already exists", output::shown(&dir.join(path)));
        }
    }

    // Read first, so that nothing is created if it cannot be changed.
    let config = with_dependency(&base, module, &[("path", &new)])?;

    for (path, text) in &files {
        let path = dir.join(path);
        output::create_file(&path, text.as_bytes(), 0o666)?;
        say!("created {}", output::shown(&path));
    }
    if is_new {
        let path = base.join(CONFIG_FILE);
        write_atomically(&path, config.as_bytes())?;
        say!(
            "added {module} to [dependencies] in {}",
            output::shown(&path)
        );
    }
    if let Some(to_add) = to_add {
        say!("{to_add}");
    }
    match rust {
        true => say!(
            "compile it with `caravel module build {module}`, and use it as caravel.{module}.{resource}"
        ),
        false => say!("use it as caravel.{module}.{resource}"),
    }
    say!("how to write modules: {guide}");
    Ok(true)
}

/// The usual name of the file for a type in Rust: `virtual_host` for `VirtualHost`.
fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}
