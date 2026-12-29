//! `caravel module`: write modules, and use those of others.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::address::without_password;
use caravel_protocol::module::CARGO;
use caravel_protocol::module::{EXTRAS, check_module_name, check_name};
use caravel_protocol::package;
use clap::{Args, Subcommand};

use crate::command;
use crate::docs;
use crate::module::build::{self, RELEASED, System};
use crate::module::changes;
use crate::module::git::{self, Entry, LOCK_FILE, Lock, Locked, Pin};
use crate::module::pages::Pages;
use crate::module::{Module, check_resource_name, hosted};
use crate::output;
use crate::project::{
    CONFIG_FILE, Dependency, EXTENSION, Modules, find_base, inside, module_name, module_server,
    modules_of,
};
use crate::secrets::write_atomically;
use crate::uplink::access;
use crate::uplink::modules::Connection;

mod outdated;
mod test;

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
    /// Use a module from a git repository, or from a caravel-server
    #[command(
        long_about = "Use a module from a git repository, or from a caravel-server.

Adds it to [dependencies] in Caravel.toml, and the commit to Caravel.lock. Commit both. Git runs
with your own keys and settings, but cannot ask for a password.

If the module uses other modules, which its own Caravel.toml lists, it offers to add those that are not in yours, in the
version that it lists. Without a terminal it only names them, unless there is --yes.

A module with resources in Rust needs --tag. Its binaries are downloaded from the release of that tag,
and their hashes go to Caravel.lock too. Hosts refuse a binary with another hash.

With --server, it is the name of a module that this server keeps, as in `caravel module add apache
--server caravel.example.org --tag v1.2.0`. Caravel.lock then has the hashes of the code and of the binaries.
A host that has joined the server needs nothing else to download them. On other computers, this takes an
access token that may read modules."
    )]
    Add {
        /// Address of the repository, as you would give it to `git clone`. With --server, the name of
        /// the module
        address: String,
        #[command(flatten)]
        version: Version,
        /// Folder of the module in the repository, if it is not at the top
        #[arg(long, value_name = "FOLDER")]
        dir: Option<PathBuf>,
        /// What to call it here, instead of the name it gives itself
        #[arg(long)]
        name: Option<String>,
        /// Get it from this caravel-server. Add the port if it is not 9140, as in host:8440
        #[arg(long, value_name = "HOST", requires = "tag", conflicts_with_all = ["dir", "name"])]
        server: Option<String>,
        /// Also add the modules that it needs, without asking
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        token: TokenFile,
    },
    /// Show which modules from git or a server have a newer version
    #[command(long_about = outdated::HELP)]
    Outdated(outdated::Options),
    /// Move modules from git or a server to the versions in Caravel.toml
    #[command(
        long_about = "Move modules from git or a server to the versions in Caravel.toml.

Run it after changing a version there, or to follow a branch. It writes the commits and hashes to
Caravel.lock, and shows which resources, parameters, properties and methods are new, different or gone. It cannot see
changes in what a resource does: read the notes of the release for that."
    )]
    Update {
        /// Only this module
        module: Option<String>,
        #[command(flatten)]
        token: TokenFile,
    },
    /// Publish a version of a module on a caravel-server
    #[command(long_about = "Publish a version of a module on a caravel-server.

Builds the module as `caravel module build --release` does, and fails if a file that belongs in git was
out of date, or is not committed. Then it sends the server the files of the module that are in git, and
its binaries. Hidden files are left out. If git has the tag, it must be on the commit that is checked out.
 Everyone who may read modules on the server, and every host, can read
all of it, so a module must not hold secrets.

A version stays what it is: the server refuses other files under the same tag. This needs an access token
that may publish the module, from `caravel-server tokens add ci --publish apache`.")]
    Publish {
        /// A module listed in Caravel.toml. Defaults to the module you are in
        module: Option<String>,
        /// The server, instead of the one in [module] in Caravel.toml. Add the port if it is not 9140, as in host:8440
        #[arg(long, value_name = "HOST")]
        server: Option<String>,
        /// What to call this version, such as v1.2.0
        #[arg(long)]
        tag: String,
        /// Another kind of system that its binaries in Rust should run on
        #[arg(long = "for", value_name = "SYSTEM")]
        systems: Vec<System>,
        #[command(flatten)]
        token: TokenFile,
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
    /// Apply the examples of a module in containers, twice
    #[command(long_about = test::HELP)]
    Test(test::Options),
    /// Print the documentation of a module's resources, as Markdown
    Docs {
        /// A module listed in Caravel.toml. Defaults to the module you are in
        module: Option<String>,
    },
}

#[derive(Args)]
pub struct TokenFile {
    /// File with an access token from `caravel-server tokens add`, or - to read it from standard
    /// input. (Default: ~/.config/caravel/token)
    #[arg(long, value_name = "FILE")]
    token_file: Option<PathBuf>,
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
            server,
            yes,
            token,
        } => {
            access::use_token_file(token.token_file);
            let base = base()?;
            let module = match (server, version.tag) {
                (Some(server), Some(tag)) => add_from(
                    &base,
                    &address,
                    &Dependency::Server(hosted::Pin::new(server, tag)?),
                )?,
                (_, tag) => add_git(&base, address, Version { tag, ..version }, dir, name)?,
            };
            add_needed(&base, module, yes)?;
            Ok(true)
        }
        Command::Outdated(options) => outdated::run(&base()?, options),
        Command::Update { module, token } => {
            access::use_token_file(token.token_file);
            update(module.as_deref())
        }
        Command::Publish {
            module,
            server,
            tag,
            systems,
            token,
        } => {
            access::use_token_file(token.token_file);
            publish(module, server, tag, systems)
        }
        Command::Build {
            module,
            systems,
            release,
        } => build(module, systems, release),
        Command::Test(options) => test::run(options),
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
fn with_dependency(base: &Path, name: &str, source: toml_edit::InlineTable) -> Result<String> {
    let text = fs::read_to_string(base.join(CONFIG_FILE))?;
    let mut document: toml_edit::DocumentMut = text.parse()?;
    document
        .entry("dependencies")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .with_context(|| format!("[dependencies] in {CONFIG_FILE} is not a table"))?
        .insert(name, toml_edit::value(source));
    Ok(document.to_string())
}

fn add_git(
    base: &Path,
    address: String,
    version: Version,
    dir: Option<PathBuf>,
    name: Option<String>,
) -> Result<Module> {
    let version = match version {
        Version { tag: Some(v), .. } => git::Version::Tag(v),
        Version {
            branch: Some(v), ..
        } => git::Version::Branch(v),
        Version { rev, .. } => {
            git::Version::Rev(rev.context("say which version, with --tag, --branch or --rev")?)
        }
    };
    let pin = Pin::new(address, version)?;
    let name = match name {
        Some(name) => name,
        None => {
            let folder = pin.clone().resolve()?.folder()?.canonicalize()?;
            module_name(&inside(&folder, dir.as_deref().unwrap_or(Path::new("")))?)?
                .context("it does not say what it is called; choose a name with --name")?
        }
    };
    add_from(base, &name, &Dependency::Git { pin, dir })
}

/// Add a module to `Caravel.toml` and `Caravel.lock`.
fn add_from(base: &Path, name: &str, from: &Dependency) -> Result<Module> {
    check_module_name(name)?;
    check_new(&modules_of(base)?, name)?;
    let (module, entry) = match from {
        Dependency::Git { pin, dir } => {
            let locked = pin.clone().resolve()?;
            let module = Module::from_git(name, &locked, dir.as_deref())?;
            let locked = with_artifacts(locked, &module)?;
            (module, Entry::Git(locked))
        }
        Dependency::Server(pin) => {
            let locked = pin.resolve(name, Lock::read(base)?.ca_of(&pin.server))?;
            (Module::from_server(name, &locked)?, Entry::Server(locked))
        }
        Dependency::Path(path) => bail!("{name} is in the folder {}", path.display()),
    };
    let config = with_dependency(base, name, source(from))?;
    write_added(base, &module, &config, entry.clone())?;
    match &entry {
        Entry::Git(locked) if !locked.artifacts.is_empty() => {
            let systems: Vec<&str> = locked.artifacts.keys().map(String::as_str).collect();
            say!("it has binaries for {}", systems.join(" and "));
        }
        Entry::Git(_) => {}
        Entry::Server(locked) => say_hashes(locked),
    }
    say_use(&module);
    Ok(module)
}

/// How `Caravel.toml` says where a module comes from.
fn source(from: &Dependency) -> toml_edit::InlineTable {
    let mut keys: Vec<(&str, String)> = vec![];
    match from {
        Dependency::Path(path) => keys.push(("path", path.display().to_string())),
        Dependency::Git { pin, dir } => {
            keys.push(("git", pin.git.clone()));
            keys.push(match &pin.version {
                git::Version::Tag(v) => ("tag", v.clone()),
                git::Version::Branch(v) => ("branch", v.clone()),
                git::Version::Rev(v) => ("rev", v.clone()),
            });
            keys.extend(dir.iter().map(|d| ("dir", d.display().to_string())));
        }
        Dependency::Server(pin) => {
            keys.push(("server", pin.server.clone()));
            keys.push(("tag", pin.tag.clone()));
        }
    }
    keys.into_iter().collect()
}

/// Offer to add the modules that `module` uses, and those that these use. A project lists all of them, so nothing is chosen
/// here if two modules want different versions of a third: it is said, and whoever looks after the project decides.
fn add_needed(base: &Path, module: Module, yes: bool) -> Result<()> {
    let mut added = vec![module];
    while let Some(module) = added.pop() {
        let needs = modules_of(&module.base)?;
        for (name, wanted) in needs.listed() {
            let user = &module.name;
            let modules = modules_of(base)?;
            let line = source(wanted).to_string();
            let line = match wanted {
                Dependency::Git { pin, .. } => without_password(&line, &pin.git),
                _ => line,
            };
            if modules.names().any(|n| n == name) {
                let here = modules.listed().find(|(n, _)| *n == name);
                let here = here.map(|(_, from)| source(from).to_string());
                if here.is_some_and(|here| here != source(wanted).to_string()) {
                    say!("{user} was made with another {name} than the one in {CONFIG_FILE}:");
                    say!("  {name} = {}", line.trim());
                }
                continue;
            }
            say!("{user} uses the module {name}, which is not in {CONFIG_FILE}:");
            say!("  {name} = {}", line.trim());
            if let Dependency::Path(_) = wanted {
                say!("it is in a folder beside {user}, so add it from there");
            } else if yes || (output::can_ask() && agrees("Add it too? [Y/n] ")?) {
                let new = add_from(base, name, wanted);
                added.push(new.with_context(|| format!("adding {name}, which {user} uses"))?);
            }
        }
    }
    Ok(())
}

fn agrees(question: &str) -> Result<bool> {
    let answer = output::ask(question)?;
    // The end of the input is no answer.
    let answer = answer.strip_suffix('\n').map(|a| a.trim().to_lowercase());
    Ok(answer.is_some_and(|a| a.is_empty() || a.starts_with('y')))
}

/// Refuse a name that is in `Caravel.toml` already.
fn check_new(modules: &Modules, name: &str) -> Result<()> {
    if modules.own.as_deref() == Some(name) {
        bail!("{name} is this module itself");
    }
    // One that is downloaded cannot be changed here, which makes `folder` fail.
    if let Ok(Some(_)) = modules.folder(name) {
        bail!(
            "{name} is in {CONFIG_FILE} already, with a path; delete that line to use the one from \
             elsewhere"
        );
    }
    if modules.names().any(|n| n == name) {
        bail!(
            "there is a module {name} in {CONFIG_FILE} already; change its version there and run \
             `caravel module update {name}`"
        );
    }
    Ok(())
}

fn write_added(base: &Path, module: &Module, config: &str, entry: Entry) -> Result<()> {
    let name = &module.name;
    let mut lock = Lock::read(base)?;
    lock.dependencies.insert(name.clone(), entry.clone());
    lock.write(base)?;
    write_atomically(&base.join(CONFIG_FILE), config.as_bytes())?;
    say!("added {name} {entry} to {CONFIG_FILE} and {LOCK_FILE}");
    Ok(())
}

fn say_use(module: &Module) {
    let resources = (module.kinds().into_iter()).map(|kind| format!("caravel.{}", kind.name));
    say!("use it as {}", resources.collect::<Vec<_>>().join(", "));
}

/// The hashes that decide what hosts run, for people to compare with what `caravel module publish` said.
fn say_hashes(locked: &hosted::Locked) {
    say!("  {}  code", locked.sha256);
    for (system, sha256) in &locked.artifacts {
        say!("  {sha256}  {system}");
    }
}

/// Add the hashes of the binaries in the module's release, if it has any.
fn with_artifacts(locked: Locked, module: &Module) -> Result<Locked> {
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
    let listed = |wanted: &String| {
        let mut from_git = modules.from_git().map(|(name, ..)| name);
        from_git.any(|name| name == wanted) || modules.from_servers().any(|(n, _)| n == wanted)
    };
    lock.dependencies.retain(|name, _| listed(name));
    let mut found = false;
    let is_wanted = |name: &str| only.is_none_or(|only| only == name);
    for (name, pin, dir) in modules.from_git().filter(|(name, ..)| is_wanted(name)) {
        found = true;
        let new = pin.clone().resolve()?;
        // Nothing is written if it does not work.
        let module = Module::from_git(name, &new, dir)?;
        let before = lock.dependencies.get(name).cloned();
        if replace(&mut lock, name, Entry::Git(with_artifacts(new, &module)?))? {
            say_changes(name, before, dir, &module);
        }
    }
    for (name, pin) in modules.from_servers().filter(|(name, _)| is_wanted(name)) {
        found = true;
        let new = pin.resolve(name, old.ca_of(&pin.server))?;
        let module = Module::from_server(name, &new)?;
        let before = lock.dependencies.get(name).cloned();
        if replace(&mut lock, name, Entry::Server(new.clone()))? {
            say_hashes(&new);
            say_changes(name, before, None, &module);
        }
    }
    if let Some(only) = only.filter(|_| !found) {
        bail!("there is no module {only:?} from git or a server in {CONFIG_FILE}");
    }
    if !found {
        say!("no modules from git or a server in {CONFIG_FILE}");
    }
    if lock != old {
        lock.write(&base)?;
    }
    Ok(true)
}

/// Say what is different for those who use a module that moved to another version.
fn say_changes(name: &str, before: Option<Entry>, dir: Option<&Path>, new: &Module) {
    let old = match before {
        None => return,
        Some(Entry::Git(old)) => Module::from_git(name, &old, dir),
        Some(Entry::Server(old)) => Module::from_server(name, &old),
    };
    match old {
        Ok(old) => {
            for line in changes::between(&old, new) {
                say!("  {line}");
            }
        }
        Err(e) => complain!(
            "{} what changed in {name} is not known, as the version before cannot be read: {e:#}",
            output::warning()
        ),
    }
}

/// Record a version, unless it is one that is there with other files. Returns whether it is another than before.
fn replace(lock: &mut Lock, name: &str, new: Entry) -> Result<bool> {
    if let Some(before) = lock.dependencies.get(name)
        && before.is_same_version(&new)
    {
        // The files of a release can be replaced, unlike a commit.
        let files = new.files();
        for (what, sha256) in before.files() {
            if files.get(&what) != Some(&sha256) {
                bail!(
                    "{name} {new} has another {what} than when it was added, or none; its maintainer \
                     should publish a new version instead. To accept it, delete {name} from {LOCK_FILE} and \
                     run this again"
                );
            }
        }
    }
    match lock.dependencies.insert(name.to_string(), new.clone()) {
        Some(before) if before == new => {
            say!("unchanged: {name} {new}");
            return Ok(false);
        }
        Some(before) => say!("updated: {name} {before} -> {new}"),
        None => say!("added: {name} {new}"),
    }
    Ok(true)
}

fn build(module: Option<String>, mut systems: Vec<System>, release: bool) -> Result<bool> {
    let (modules, name) = named(module)?;
    if release {
        systems.extend(RELEASED);
        // Not for one that was downloaded, which `built` refuses.
        if let Ok(Some(folder)) = modules.folder(&name) {
            if !folder.join(CARGO).is_file() {
                bail!("{name} has no code in Rust, so a tag is all that a release of it needs");
            }
            check_own_name(&folder, &name)?;
        }
    }
    let (module, changed) = built(&modules, &name, &systems)?;
    if release {
        check_unchanged(&changed)?;
        build::release(&name, &module.base, &systems)?;
    }
    Ok(true)
}

/// The name is part of the names of the files, and hosts know no other.
fn check_own_name(folder: &Path, name: &str) -> Result<()> {
    if module_name(folder)?.as_deref() != Some(name) {
        bail!("a release needs [module] with name = \"{name}\" in the module's {CONFIG_FILE}");
    }
    Ok(())
}

/// Refuse to release what is not what git has.
fn check_unchanged(changed: &[PathBuf]) -> Result<()> {
    if !changed.is_empty() {
        let changed = changed.iter().map(|p| output::shown(p).to_string());
        bail!(
            "out of date until now: {}; commit that, and give the tag to that commit",
            changed.collect::<Vec<_>>().join(", ")
        );
    }
    Ok(())
}

/// A tag in git and a version on the server that are not the same code would mislead everyone who looks up what
/// hosts run. Without such a tag, there is nothing to compare.
fn check_git_tag(folder: &Path, tag: &str) -> Result<()> {
    let commit = |name: &str| {
        let name = format!("{name}^{{commit}}");
        command::git(folder, &["rev-parse", "--verify", "--quiet", &name])
    };
    // A folder without git has no tags.
    let (Ok(Some(tagged)), Ok(head)) = (commit(&format!("refs/tags/{tag}")), commit("HEAD")) else {
        return Ok(());
    };
    if head.as_ref() != Some(&tagged) {
        bail!("the tag {tag} is on another commit than the one that is checked out");
    }
    Ok(())
}

fn publish(
    module: Option<String>,
    server: Option<String>,
    tag: String,
    mut systems: Vec<System>,
) -> Result<bool> {
    let (modules, name) = named(module)?;
    check_name(&name)?;
    let folder = (modules.folder(&name)?)
        .with_context(|| format!("there is no module {name:?} in {CONFIG_FILE}"))?;
    check_own_name(&folder, &name)?;
    let server = match server {
        Some(server) => server,
        None => module_server(&folder)?.with_context(|| {
            format!("name the server with --server, or as `server` in [module] in the module's {CONFIG_FILE}")
        })?,
    };
    let to = hosted::Pin::new(server, tag)?;
    check_git_tag(&folder, &to.tag)?;
    let in_rust = folder.join(CARGO).is_file();
    if in_rust {
        systems.extend(RELEASED);
    }
    let server = hosted::server_at(&to.server)?;
    // First, as compiling takes a while.
    let connection = Connection::with_token(&server)?;
    let (module, changed) = built(&modules, &name, &systems)?;
    check_unchanged(&changed)?;
    if module.kinds().is_empty() {
        bail!("{name} has no resources yet");
    }
    if in_rust {
        build::release(&name, &module.base, &systems)?;
    }
    let version = package::version(&name, &to.tag, &module.base)?;
    let artifacts: Vec<PathBuf> = version.artifacts.into_values().collect();
    let new = connection.publish(&version.module, &version.code, &artifacts)?;
    match new {
        true => say!("published {} on {}", version.module, to.server),
        false => say!("unchanged: {} on {}", version.module, to.server),
    }
    say_hashes(&hosted::Locked::of(
        &version.module,
        &to.server,
        connection.ca(),
    ));
    Ok(true)
}

/// Compile a module and write its pages. Returns the files for git that changed.
fn built(modules: &Modules, name: &str, systems: &[System]) -> Result<(Module, Vec<PathBuf>)> {
    let mut changed = vec![];
    // Not for one that was downloaded, which `open` can read.
    if let Ok(Some(folder)) = modules.folder(name) {
        changed = build::build(name, &folder, systems)?;
    }
    let module = modules.open(name)?;
    if module.is_built_in() {
        bail!("{name} is part of Caravel, so there is nothing to build");
    }
    if let Some(origin) = &module.origin {
        bail!("{name} comes from {}, so build it there", origin.address());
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
    } = Pages::of(&module)?;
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
    Ok((module, changed))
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
    let config = with_dependency(&base, module, source(&Dependency::Path(new.into())))?;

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
