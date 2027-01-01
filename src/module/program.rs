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
use caravel_devkit::common::{check_path, clean, clean_environment};
use caravel_devkit::protocol::{
    self, Answer, Declared, Described, Description, Request, Step, Task,
};
use caravel_devkit::{Context as Shared, command, place};
use caravel_protocol::download::sha256_of;
use caravel_protocol::module::{CARGO, DESCRIPTION, FOLDER};
use caravel_protocol::release::Release;
use nix::unistd::Uid;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Origin;
use super::hosted;
use super::lock::LOCK_FILE;
use super::release;
use super::types::Type;
use crate::docs::BOOK;
use crate::output;
use crate::project::{files_below, module_name, module_programs};
use crate::report::Change;
use crate::resource::common::sha256_hex;
use crate::resource::purge::Stays;
use crate::resource::{Context, Instance, Kind, State, properties};
use crate::secrets::Session;

/// Says what was compiled on this computer. Git ignores it, like the binaries themselves.
const COMPILED: &str = "built.json";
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
    /// SHA-256 of all files that cargo made each binary from, where that is known. Until 0.8.0 there was no such thing, and the
    /// binary could be older than `source`. So it has to be there, or the rest does not count.
    pub files: BTreeMap<String, String>,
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
    /// The same, from the server that keeps the module.
    Server(hosted::Locked),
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
    /// The program of the module in `base`, or `None` if it has no Rust code. `origin` is where it was
    /// downloaded from, if it was.
    pub fn open(module: &str, base: &Path, origin: Option<&Origin>) -> Result<Option<Self>> {
        if !base.join(CARGO).is_file() {
            return Ok(None);
        }
        let place = match origin {
            Some(Origin::Server(locked)) => Some(Place::Server(locked.clone())),
            Some(Origin::Git { locked, .. }) => {
                let release = Release::of(
                    module_name(base)?,
                    module_programs(base)?,
                    &locked.pin.git,
                    locked.pin.version.tag(),
                )?;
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

    /// The SHA-256 of each binary, by system.
    fn artifacts(&self) -> &BTreeMap<String, String> {
        match &self.place {
            Place::Build(artifacts) | Place::Release(_, artifacts) => artifacts,
            Place::Server(locked) => &locked.artifacts,
            #[cfg(feature = "extras")]
            Place::Own => {
                static NONE: BTreeMap<String, String> = BTreeMap::new();
                &NONE
            }
        }
    }

    /// Whether it can run on this kind of system.
    pub fn fits(&self) -> bool {
        self.is_own() || self.artifacts().contains_key(&system())
    }

    /// Download the binaries of its release for all systems, and return their hashes for `Caravel.lock`.
    pub fn fetch(&self) -> Result<BTreeMap<String, String>> {
        match &self.place {
            #[cfg(feature = "extras")]
            Place::Own => Ok(BTreeMap::new()),
            Place::Release(release, _) => release::artifacts(release),
            Place::Build(artifacts) => Ok(artifacts.clone()),
            Place::Server(locked) => Ok(locked.artifacts.clone()),
        }
    }

    /// The hash in `Caravel.lock` of the binary for `system`.
    fn wanted<'a>(
        &self,
        artifacts: &'a BTreeMap<String, String>,
        system: &str,
    ) -> Result<&'a String> {
        let module = &self.module;
        if artifacts.is_empty() {
            bail!(
                "{LOCK_FILE} has no binaries for the module {module}; run `caravel module update {module}`"
            );
        }
        artifacts.get(system).with_context(|| {
            let others: Vec<&str> = artifacts.keys().map(String::as_str).collect();
            format!(
                "the module {module} has no binary for {system}, only for {}",
                others.join(" and ")
            )
        })
    }

    /// The binary for this system, unless there is something wrong with it.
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
            Place::Release(release, artifacts) => {
                let sha256 = self.wanted(artifacts, &system)?;
                release::program(release, &self.base, &system, sha256)
                    .with_context(|| format!("module {module}"))?
            }
            Place::Server(locked) => {
                let sha256 = self.wanted(&locked.artifacts, &system)?;
                locked
                    .program(module, &self.base, sha256)
                    .with_context(|| format!("module {module}: the binary for {system}"))?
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

/// Refuse a `get` that could never work, when the module is built or loaded.
fn check_get(of: &Described) -> Result<()> {
    if of.get.is_empty() {
        return Ok(());
    }
    let given = |name: &str| of.get.iter().any(|g| g == name) || of.get_with.get(name).is_some();
    let required = of.params["required"].as_array().into_iter().flatten();
    if let Some(name) = required.filter_map(Value::as_str).find(|name| !given(name)) {
        bail!(
            "`get` needs a value for {name}, which is required; name it in NAMED_BY, or give one in get_with"
        );
    }
    let with = of
        .get_with
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name);
    let mut names = of.get.iter().chain(with);
    match names.find(|name| of.params["properties"].get(name).is_none()) {
        Some(name) => bail!("{name}, which `get` uses, is no parameter"),
        None => Ok(()),
    }
}

impl RustResource {
    pub fn read(module: &str, from: Described) -> Result<Self> {
        let name = format!("{module}.{}", from.name);
        let read = || -> Result<Self> {
            super::check_resource_name(&from.name)?;
            check_get(&from)?;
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
            let kind = Kind::new(&name, from.params, handle);
            Ok(Self {
                kind: Kind {
                    get: (!from.get.is_empty()).then(|| match from.get_with {
                        Value::Null => json!({}),
                        with => with,
                    }),
                    named_by: from.get,
                    ..kind
                },
                params,
                timeout: Duration::from_secs(from.timeout),
                name: from.name.clone(),
            })
        };
        read().with_context(|| name)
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
    /// What it said that the run did.
    kept: RefCell<State>,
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
                writes: vec![],
            },
            context: RefCell::new(Shared {
                sensitive,
                ..ctx.shared.clone()
            }),
            kept: RefCell::default(),
            secrets: Rc::clone(&ctx.secrets),
        };
        declaration.declared = match declaration.ask(Task::Declare)? {
            Answer::Declared(declared) => declared,
            _ => return unexpected(),
        };
        let writes = std::mem::take(&mut declaration.declared.writes);
        declaration.declared.writes = check_writes(writes)?;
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
            max_output: command::most_output(),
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
        self.kept.borrow_mut().extend(response.kept);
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

/// The most files that one declaration may say that it writes, and the most bytes in the path of one.
const WRITES: usize = 10_000;
const PATH_LENGTH: usize = 4096;

/// What a program says that it writes. It ends up in messages, and is compared with the folders that are purged.
fn check_writes(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if paths.len() > WRITES {
        bail!(
            "its `writes` has {} paths, and at most {WRITES} are possible",
            paths.len()
        );
    }
    let check = |path: PathBuf| {
        let text = path.to_string_lossy();
        if text.len() > PATH_LENGTH {
            bail!(
                "its `writes` has a path of {} bytes, and at most {PATH_LENGTH} are possible",
                text.len()
            );
        }
        // Quoted, which also writes out control characters.
        if text.contains(char::is_control) {
            bail!("its `writes` has a path with a control character: {path:?}");
        }
        check_path(&path).with_context(|| format!("its `writes` has {path:?}"))?;
        Ok(clean(&path))
    };
    paths.into_iter().map(check).collect()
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
    fn identity(&self) -> String {
        self.name()
    }
    // The devkit has nothing with which a program could say that it removes what others declare.
    fn exclusive(&self) -> Option<String> {
        None
    }
    fn purges(&self, _ctx: &Context) -> Result<Option<(PathBuf, Stays)>> {
        Ok(None)
    }
    fn writes(&self) -> Vec<PathBuf> {
        self.declared.writes.clone()
    }
    // Its files of the project were checked with its parameters, in `Type::take`.
    fn sources(&self) -> Vec<&Path> {
        vec![]
    }
    // Only `Exec` has the output of a command as a property.
    fn passes_secret(&self, _secrets: &Session) -> bool {
        false
    }
    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        // The same as for the declared paths, now by where links lead.
        for path in &self.declared.writes {
            // What the program thinks of a path that cannot be looked at is up to the program.
            if let Ok(place) = place::Place::find(path) {
                ctx.files.claim(&place)?;
            }
        }
        self.with(ctx).changes(Task::Check)
    }
    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        self.with(ctx).change(Task::Apply)
    }
    fn state(&self) -> Result<State> {
        match self.ask(Task::State)? {
            Answer::State(state) => {
                let mut state = properties(state)?;
                state.extend(self.kept.borrow().clone());
                Ok(state)
            }
            _ => unexpected(),
        }
    }
    fn exists(&self) -> Result<bool> {
        match self.ask(Task::Exists)? {
            Answer::Exists(exists) => Ok(exists),
            _ => unexpected(),
        }
    }
    fn read(&self, property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        bail!("{property} is not implemented")
    }
    fn stays(&self, _property: &str, _change: &Change) -> bool {
        false
    }
    fn looks_at(&self) -> Vec<PathBuf> {
        vec![]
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
    fn identity(&self) -> String {
        String::new()
    }
    fn keys(&self) -> Vec<String> {
        vec![]
    }
    fn exclusive(&self) -> Option<String> {
        None
    }
    fn writes(&self) -> Vec<PathBuf> {
        vec![]
    }
    fn purges(&self, _ctx: &Context) -> Result<Option<(PathBuf, Stays)>> {
        Ok(None)
    }
    fn sources(&self) -> Vec<&Path> {
        vec![]
    }
    fn passes_secret(&self, _secrets: &Session) -> bool {
        false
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
    fn exists(&self) -> Result<bool> {
        Ok(true)
    }
    fn read(&self, property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        bail!("{property} is not implemented")
    }
    fn stays(&self, _property: &str, _change: &Change) -> bool {
        false
    }
    fn looks_at(&self) -> Vec<PathBuf> {
        vec![]
    }
    fn check_action(&self, _ctx: &Context, _action: &str) -> Result<Vec<Change>> {
        Ok(vec![])
    }
    fn apply_action(&self, _action: &str, _changes: &[Change]) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_answer_without_writes_is_one_that_writes_nothing() {
        let declared = json!({ "name": "x", "keys": [] });
        let declared: Declared = serde_json::from_value(declared).unwrap();
        assert!(declared.writes.is_empty());
        // A program that has none does not say so either.
        assert!(!serde_json::to_string(&declared).unwrap().contains("writes"));
    }

    #[test]
    fn what_a_program_says_that_it_writes_is_not_trusted() {
        let check = |paths: &[&str]| check_writes(paths.iter().map(PathBuf::from).collect());
        let refused = |paths: &[&str], why: &str| {
            let said = format!("{:#}", check(paths).unwrap_err());
            assert!(said.contains(why), "{said}");
            assert!(
                !said.contains(char::is_control) && said.len() < 300,
                "{said}"
            );
        };
        assert_eq!(
            check(&["/a//b/./c/", "/"]).unwrap(),
            ["/a/b/c", "/"].map(PathBuf::from)
        );
        refused(&["/a", "b/c"], "must be absolute, got \"b/c\"");
        refused(&[""], "must be absolute");
        refused(&["/a/../b"], "must not contain '..'");
        refused(&["/a\nerror: b\u{1b}[31m"], "a control character");
        refused(&[&"/a".repeat(PATH_LENGTH)], "8192 bytes");
        refused(&vec!["/a"; WRITES + 1], "10001 paths");
        assert_eq!(check(&vec!["/a"; WRITES]).unwrap().len(), WRITES);
    }
}
