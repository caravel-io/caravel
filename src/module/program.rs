//! The resources that a module has in Rust: a program that Caravel starts for each step.
//!
//! `caravel module build` compiles it, and puts it in the module's `artifacts` folder, which git ignores. It also
//! writes down what the resources are, as text, which is in git. Everything apart from running them, such
//! as documentation, needs only that description. Hosts have no Rust, and get the binary from a release of
//! the module: see [`release`](super::release).

use std::cell::{OnceCell, RefCell};
use std::collections::BTreeMap;
use std::env::consts::{ARCH, OS};
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use caravel_devkit::common::clean_environment;
use caravel_devkit::protocol::{
    self, Answer, Declared, Described, Description, Request, Step, Task,
};
use caravel_devkit::{Context as Shared, command};
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::git::{LOCK_FILE, Locked};
use super::release::Release;
use super::types::Type;
use crate::docs::BOOK;
use crate::output;
use crate::project::{files_below, module_name, module_programs};
use crate::report::Change;
use crate::resource::common::sha256_hex;
use crate::resource::download::sha256_of;
use crate::resource::{Context, Instance, Kind, State, properties};
use crate::secrets::Session;

/// The folder in a module with what `caravel module build` made of its Rust code.
pub const FOLDER: &str = "artifacts";
pub const DESCRIPTION: &str = "description.json";
/// Says what was compiled on this computer. Git ignores it, like the binaries themselves.
const COMPILED: &str = "built.json";
/// Says that a module has code in Rust.
pub const CARGO: &str = "Cargo.toml";
/// The argument with which Caravel is the program of the extras.
pub const EXTRAS_PROGRAM: &str = "__extras";
/// The most that a program may answer.
const LIMIT: u64 = 64 * 1024 * 1024;

/// This kind of system, as in `linux-aarch64`.
pub fn system() -> String {
    format!("{OS}-{ARCH}")
}

/// `artifacts/description.json`.
#[derive(Serialize, Deserialize)]
pub struct Built {
    /// SHA-256 of the code it was made from.
    pub source: String,
    #[serde(flatten)]
    pub description: Description,
}

impl Built {
    /// What was built before, if anything was.
    pub fn read(base: &Path) -> Result<Option<Self>> {
        let path = base.join(FOLDER).join(DESCRIPTION);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let read = || -> Result<Self> {
            let value: Value = serde_json::from_str(&text)?;
            if value["protocol"] != protocol::VERSION {
                bail!(
                    "it was built for another version of Caravel; build the module again, or use the \
                     Caravel it is for"
                );
            }
            Ok(serde_json::from_value(value)?)
        };
        read().map(Some).with_context(|| path.display().to_string())
    }

    pub fn write(&self, base: &Path) -> Result<PathBuf> {
        let path = base.join(FOLDER).join(DESCRIPTION);
        let mut text = serde_json::to_vec_pretty(self)?;
        text.push(b'\n');
        output::write_file(&path, &text, 0o644)?;
        Ok(path)
    }
}

/// `artifacts/built.json`.
#[derive(Serialize, Deserialize)]
pub struct Compiled {
    /// SHA-256 of the code it was made from.
    pub source: String,
    /// SHA-256 of the binary for each kind of system.
    pub artifacts: BTreeMap<String, String>,
}

impl Compiled {
    /// What was compiled here before, if anything was. One that cannot be read counts for nothing, as
    /// building again replaces it.
    pub fn read(base: &Path) -> Option<Self> {
        let text = fs::read(base.join(FOLDER).join(COMPILED)).ok()?;
        serde_json::from_slice(&text).ok()
    }

    pub fn write(&self, base: &Path) -> Result<()> {
        let mut text = serde_json::to_vec_pretty(self)?;
        text.push(b'\n');
        output::write_file(&base.join(FOLDER).join(COMPILED), &text, 0o644)
    }
}

/// SHA-256 of all that the program is made from, with or without `Cargo.lock`.
pub fn source_hash(base: &Path, with_lock: bool) -> Result<String> {
    let code = base.join("src");
    let mut files = match code.is_dir() {
        true => files_below(&code)?,
        false => vec![],
    };
    files.extend([CARGO, "build.rs"].map(|name| base.join(name)));
    files.extend(with_lock.then(|| base.join("Cargo.lock")));
    let mut all = String::new();
    for path in files.iter().filter(|path| path.is_file()) {
        let content = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let name = path.strip_prefix(base)?.display().to_string();
        all += &format!("{} {name}\n", sha256_hex(&content));
    }
    Ok(sha256_hex(all.as_bytes()))
}

/// Where the program for this system comes from.
enum Place {
    /// It is Caravel itself, for the extras.
    #[cfg(feature = "extras")]
    Own,
    /// It is in the module's folder, if it was compiled here from the code as it is now.
    Build(BTreeMap<String, String>),
    /// It is downloaded when it is needed, and must have the hash in `Caravel.lock`.
    Release(Release, BTreeMap<String, String>),
}

/// The program of a module.
pub struct Program {
    /// The module, in the messages of [`Program::problem`].
    module: String,
    base: PathBuf,
    place: Place,
    pub resources: Vec<RustResource>,
    /// That for this system, once it is known to be good.
    checked: OnceCell<PathBuf>,
}

/// A resource written in Rust.
pub struct RustResource {
    pub kind: Kind,
    /// Without the module: `Login`.
    pub name: String,
    params: Type,
    timeout: Duration,
}

impl Program {
    /// The program of the module in `base`, or `None` if it has no Rust code. `locked` is the version of
    /// one from git.
    pub fn open(module: &str, base: &Path, locked: Option<&Locked>) -> Result<Option<Self>> {
        if !base.join(CARGO).is_file() {
            return Ok(None);
        }
        let place = match locked {
            Some(locked) => {
                let release = Release::of(module_name(base)?, module_programs(base)?, locked)?;
                Some(Place::Release(release, locked.artifacts.clone()))
            }
            None => None,
        };
        let run = match place {
            Some(_) => {
                "its maintainer must run `caravel module build`, and publish a new version".into()
            }
            None => format!("run `caravel module build {module}`"),
        };
        let built = Built::read(base)?
            .with_context(|| format!("its resources in Rust are not built yet: {run}"))?;
        if built.source != source_hash(base, true)? {
            bail!("its code in Rust changed after it was built: {run}");
        }
        let place = place.unwrap_or_else(|| {
            let compiled = Compiled::read(base).filter(|c| c.source == built.source);
            Place::Build(compiled.map(|c| c.artifacts).unwrap_or_default())
        });
        let resources = read_all(module, built.description)?;
        Ok(Some(Self {
            module: module.to_string(),
            base: base.to_path_buf(),
            place,
            resources,
            checked: OnceCell::new(),
        }))
    }

    /// That of the extras, which is Caravel itself.
    #[cfg(feature = "extras")]
    pub fn own(module: &str, base: &Path) -> Result<Self> {
        Ok(Self {
            module: module.to_string(),
            base: base.to_path_buf(),
            place: Place::Own,
            resources: read_all(module, caravel_extras::module().describe())?,
            checked: OnceCell::new(),
        })
    }

    /// Whether it is Caravel itself.
    fn is_own(&self) -> bool {
        #[cfg(feature = "extras")]
        return matches!(self.place, Place::Own);
        #[cfg(not(feature = "extras"))]
        false
    }

    /// Whether it can run on this kind of system.
    pub fn fits(&self) -> bool {
        match &self.place {
            #[cfg(feature = "extras")]
            Place::Own => true,
            Place::Build(artifacts) | Place::Release(_, artifacts) => {
                artifacts.contains_key(&system())
            }
        }
    }

    /// Download the binaries of its release for all systems, and return their hashes for `Caravel.lock`.
    pub fn fetch(&self) -> Result<BTreeMap<String, String>> {
        match &self.place {
            #[cfg(feature = "extras")]
            Place::Own => Ok(BTreeMap::new()),
            Place::Release(release, _) => release.artifacts(),
            Place::Build(artifacts) => Ok(artifacts.clone()),
        }
    }

    /// The program for this system, unless there is something wrong with it.
    fn path(&self) -> Result<&Path> {
        if let Some(path) = self.checked.get() {
            return Ok(path);
        }
        let system = system();
        let module = &self.module;
        let path = match &self.place {
            // On Linux this works also when a new Caravel was installed meanwhile, and is always the one that runs.
            #[cfg(feature = "extras")]
            Place::Own if cfg!(target_os = "linux") => "/proc/self/exe".into(),
            #[cfg(feature = "extras")]
            Place::Own => std::env::current_exe().context("finding the program of Caravel")?,
            Place::Release(_, artifacts) if artifacts.is_empty() => bail!(
                "{LOCK_FILE} has no binaries for the module {module}; run `caravel module update {module}`"
            ),
            Place::Release(release, artifacts) => {
                let Some(sha256) = artifacts.get(&system) else {
                    let others: Vec<&str> = artifacts.keys().map(String::as_str).collect();
                    bail!(
                        "the module {module} has no binary for {system}, only for {}",
                        others.join(" and ")
                    );
                };
                release
                    .program(&self.base, &system, sha256)
                    .with_context(|| format!("module {module}"))?
            }
            Place::Build(artifacts) => {
                let Some(wanted) = artifacts.get(&system) else {
                    bail!(
                        "the module {module} was not compiled for {system} here; run `caravel module build \
                         {module}`. Hosts get binaries from a release of the module: see \
                         {BOOK}guide/deploying-modules/"
                    );
                };
                let folder = self.base.join(FOLDER);
                let path = folder.join(&system);
                trusted(&[&self.base, &folder, &path])?;
                if sha256_of(&path)? != *wanted {
                    bail!(
                        "{} is not the binary that was compiled here; run `caravel module build {module}`",
                        path.display()
                    );
                }
                path
            }
        };
        Ok(self.checked.get_or_init(|| path))
    }
}

fn read_all(module: &str, description: Description) -> Result<Vec<RustResource>> {
    let resources = description.resources.into_iter();
    let mut resources = resources
        .map(|r| RustResource::read(module, r))
        .collect::<Result<Vec<_>>>()?;
    resources.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(resources)
}

/// Refuse a binary that another user can have changed. It must belong to root, to whoever runs
/// Caravel, or to the owner of the module, whose Luau code runs anyway.
pub fn trusted(paths: &[&Path]) -> Result<()> {
    let look = |path: &Path| -> Result<Metadata> {
        fs::symlink_metadata(path).with_context(|| format!("inspecting {}", path.display()))
    };
    let owner = paths.first().map(|base| look(base)).transpose()?;
    let owners = [
        Some(0),
        Some(Uid::effective().as_raw()),
        owner.map(|m| m.uid()),
    ];
    for path in paths {
        let meta = look(path)?;
        if meta.is_symlink() {
            bail!("{} is a link, so it is not run", path.display());
        }
        if !owners.contains(&Some(meta.uid())) {
            bail!(
                "{} belongs to another user than its module, so it is not run",
                path.display()
            );
        }
        if meta.mode() & 0o002 != 0 {
            bail!(
                "every user can change {}, so it is not run; take that right away with `chmod o-w`",
                path.display()
            );
        }
    }
    Ok(())
}

/// Ask a program something. With `own`, the program is Caravel itself. Returns its answer, and the lines that it printed for people. With
/// `hide`, nothing of these ends up in an error.
fn ask(
    path: &Path,
    own: bool,
    request: &Request,
    timeout: Duration,
    hide: bool,
) -> Result<(protocol::Response, Vec<String>)> {
    let mut program = std::process::Command::new(path);
    program
        .args(own.then_some(EXTRAS_PROGRAM))
        .env_clear()
        .envs(clean_environment(None))
        .current_dir("/");
    let answer = command::exchange(&mut program, &serde_json::to_vec(request)?, LIMIT, timeout);
    let answer = answer.map_err(|e| match e.downcast_ref::<std::io::Error>() {
        Some(io) if io.kind() == ErrorKind::PermissionDenied => anyhow!(
            "{} may not be run here; it must be executable, and not on a file system that is mounted \
             with noexec",
            path.display()
        ),
        _ => e,
    })?;
    // Advice about the program's own code, which means nothing here.
    let printed = answer.stderr.lines();
    let printed: Vec<String> = printed
        .filter(|l| !l.trim().is_empty() && !l.starts_with("note: run with `RUST_BACKTRACE"))
        .map(str::to_string)
        .collect();
    match serde_json::from_slice(&answer.stdout) {
        Ok(response) if answer.status.success() => Ok((response, printed)),
        _ => {
            let details = match hide {
                true => "(details hidden because sensitive is set)".into(),
                false => printed.join("\n"),
            };
            bail!("the program crashed ({}): {details}", answer.status)
        }
    }
}

/// What a program that was just built says about itself.
pub fn describe(path: &Path) -> Result<Description> {
    let (response, _) = ask(
        path,
        false,
        &Request::Describe,
        Duration::from_secs(30),
        false,
    )?;
    match response.answer {
        Answer::Description(description) if description.protocol == protocol::VERSION => {
            Ok(description)
        }
        Answer::Description(description) => bail!(
            "it uses caravel-devkit {}, which is for another version of Caravel",
            description.kit
        ),
        _ => bail!("the program did not say what resources it has"),
    }
}

impl RustResource {
    pub fn read(module: &str, from: Described) -> Result<Self> {
        let read = || -> Result<Self> {
            super::check_resource_name(&from.name)?;
            let mut handle = from.handle;
            if !handle["properties"].is_object() {
                handle = super::types::schema("", &[]);
            }
            for (schema, what, taken) in [
                (&from.params, "parameters", "on_change"),
                (&handle, "Handle", "changed"),
            ] {
                if schema["properties"].get(taken).is_some() {
                    bail!("every resource has `{taken}` already; leave it out of the {what}");
                }
            }
            let params = Type::table(&from.params)?;
            let name = format!("{module}.{}", from.name);
            Ok(Self {
                kind: Kind::new(&name, from.params, handle),
                params,
                timeout: Duration::from_secs(from.timeout),
                name: from.name.clone(),
            })
        };
        read().with_context(|| format!("{module}.{}", from.name))
    }

    /// What it takes, for the engine.
    pub fn params(&self) -> &Type {
        &self.params
    }
}

/// One declaration of a resource written in Rust.
pub struct Declaration {
    program: Rc<Program>,
    /// Position in [`Program::resources`].
    resource: usize,
    params: Value,
    declared: Declared,
    /// How the run was going when it was last looked at.
    context: RefCell<Shared>,
    secrets: Rc<Session>,
}

impl Declaration {
    /// Have the program check the parameters.
    pub fn new(
        program: &Rc<Program>,
        resource: usize,
        params: Value,
        ctx: &Context,
    ) -> Result<Self> {
        let sensitive = params["sensitive"] == true;
        let mut declaration = Self {
            program: Rc::clone(program),
            resource,
            params,
            declared: Declared {
                name: String::new(),
                keys: vec![],
            },
            context: RefCell::new(Shared {
                sensitive,
                ..ctx.shared.clone()
            }),
            secrets: Rc::clone(&ctx.secrets),
        };
        declaration.declared = match declaration.ask(Task::Declare)? {
            Answer::Declared(declared) => declared,
            _ => return unexpected(),
        };
        Ok(declaration)
    }

    /// Remember how the run is going now.
    fn with(&self, ctx: &Context) -> &Self {
        let sensitive = self.context.borrow().sensitive;
        self.context.replace(Shared {
            sensitive,
            ..ctx.shared.clone()
        });
        self
    }

    fn ask(&self, task: Task) -> Result<Answer> {
        let resource = &self.program.resources[self.resource];
        let context = self.context.borrow().clone();
        let sensitive = context.sensitive;
        let request = Request::Step(Box::new(Step {
            protocol: protocol::VERSION,
            resource: resource.name.clone(),
            params: self.params.clone(),
            context,
            task,
        }));
        let path = self.program.path()?;
        let (response, printed) = ask(
            path,
            self.program.is_own(),
            &request,
            resource.timeout,
            sensitive,
        )?;
        if !sensitive {
            for line in printed {
                complain!("{}: {}", resource.kind.name, self.secrets.mask(&line));
            }
            for diff in &response.diffs {
                output::diff(&self.secrets.mask(diff));
            }
        }
        // Also of a `sensitive` one, as a secret in a file that everyone can read is worth a warning.
        for warning in &response.warnings {
            complain!("{} {}", output::warning(), self.secrets.mask(warning));
        }
        match response.answer {
            Answer::Error(why) => Err(anyhow!(why)),
            answer => Ok(answer),
        }
    }

    fn changes(&self, task: Task) -> Result<Vec<Change>> {
        match self.ask(task)? {
            Answer::Changes(changes) => Ok(changes),
            _ => unexpected(),
        }
    }

    /// Once it has begun to change something, asking to stop does not end it halfway.
    fn change(&self, task: Task) -> Result<()> {
        match command::to_the_end(|| self.ask(task))? {
            Answer::Done => Ok(()),
            _ => unexpected(),
        }
    }
}

fn unexpected<T>() -> Result<T> {
    bail!("the program answered something else than it was asked")
}

impl Instance for Declaration {
    fn name(&self) -> String {
        self.declared.name.clone()
    }
    fn keys(&self) -> Vec<String> {
        self.declared.keys.clone()
    }
    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        self.with(ctx).changes(Task::Check)
    }
    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        self.with(ctx).change(Task::Apply)
    }
    fn state(&self) -> Result<State> {
        match self.ask(Task::State)? {
            Answer::State(state) => properties(state),
            _ => unexpected(),
        }
    }
    fn check_action(&self, ctx: &Context, action: &str) -> Result<Vec<Change>> {
        self.with(ctx).changes(Task::CheckAction(action.into()))
    }
    fn apply_action(&self, action: &str, _changes: &[Change]) -> Result<()> {
        self.change(Task::ApplyAction(action.into()))
    }
}

/// A declaration that nobody can check here, so it does nothing: its program cannot run on this system, or a value
/// in it is not known in `caravel validate`. Its parameters have the right types.
pub struct Unchecked;

impl Instance for Unchecked {
    fn name(&self) -> String {
        String::new()
    }
    fn keys(&self) -> Vec<String> {
        vec![]
    }
    fn check(&self, _ctx: &Context) -> Result<Vec<Change>> {
        Ok(vec![])
    }
    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<()> {
        Ok(())
    }
    fn state(&self) -> Result<State> {
        Ok(State::new())
    }
    fn check_action(&self, _ctx: &Context, _action: &str) -> Result<Vec<Change>> {
        Ok(vec![])
    }
    fn apply_action(&self, _action: &str, _changes: &[Change]) -> Result<()> {
        Ok(())
    }
}
