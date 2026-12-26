//! The interface every resource implements.
//!
//! The engine calls [`Resource::check`] to find differences and calls
//! [`Resource::apply`] only when there are some and check mode is off. A resource
//! therefore cannot change the system during check mode, as long as `check` only reads.
//! The one exception is `Package`, which may refresh the package index in `check`, as that
//! decides what there is to change. It does not in check mode.

use std::path::PathBuf;
use std::rc::Rc;

use anyhow::Result;
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::report::Change;
use crate::secrets::Session;

pub mod account;
pub mod archive;
pub mod authorized_key;
pub mod common;
pub mod cron;
pub mod download;
pub mod exec;
pub mod file;
pub mod file_line;
pub mod git_repo;
pub mod mount;
pub mod package;
pub mod package_repo;
pub mod service;
pub mod sysctl;
pub mod timer;

pub struct Context {
    /// Check mode: report differences, change nothing.
    pub check: bool,
    /// Show content diffs on screen.
    pub diff: bool,
    /// Directory of the manifest, for resolving relative `source` paths.
    pub base_dir: PathBuf,
    /// An earlier resource in this check run would have changed something.
    pub pending: bool,
    /// Decrypts `.age` sources.
    pub secrets: Rc<Session>,
    /// The declaration being run holds a secret, so new files should be private.
    pub secret: bool,
}

impl Context {
    /// Whether something missing now might exist by the time a real run got here. A
    /// resource reports "would change" instead of failing only when this is true.
    pub fn may_be_supplied(&self) -> bool {
        self.check && self.pending
    }

    /// What something needs, or `None` if it is missing now but may be supplied.
    pub fn need<T>(&self, found: Result<T>) -> Result<Option<T>> {
        match found {
            Ok(found) => Ok(Some(found)),
            Err(_) if self.may_be_supplied() => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// For a resource applying a `File` of its own, whose differences were already shown.
    pub fn quiet(&self) -> Self {
        Self {
            check: false,
            diff: false,
            base_dir: self.base_dir.clone(),
            pending: false,
            secrets: Rc::clone(&self.secrets),
            secret: self.secret,
        }
    }
}

pub type State = Map<String, Value>;

/// Calls a macro once with every resource type. Add new resources here: the engine
/// registers them and the documentation is generated for them.
macro_rules! each_resource {
    ($with:ident) => {
        $with!(
            $crate::resource::file::File,
            $crate::resource::file_line::FileLine,
            $crate::resource::exec::Exec,
            $crate::resource::package::Package,
            $crate::resource::package_repo::PackageRepo,
            $crate::resource::archive::Archive,
            $crate::resource::git_repo::GitRepo,
            $crate::resource::service::Service,
            $crate::resource::timer::Timer,
            $crate::resource::cron::Cron,
            $crate::resource::mount::Mount,
            $crate::resource::sysctl::Sysctl,
            $crate::resource::account::Group,
            $crate::resource::account::User,
            $crate::resource::authorized_key::AuthorizedKey
        )
    };
}
pub(crate) use each_resource;

/// The JSON schema of `T`, with the types it uses written out in place.
pub fn schema<T: JsonSchema>() -> Value {
    SchemaSettings::default()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

/// A type of resource, as the engine and the documentation see it.
pub struct Kind {
    /// What it is called in output, such as `File`.
    pub name: String,
    /// Methods on the handle, such as `restart`.
    pub actions: Vec<String>,
    /// Schema of the parameters, with [`MetaParams`].
    pub params: Value,
    /// Schema of the table a declaration returns.
    pub handle: Value,
    /// Names the handle can be indexed with.
    pub properties: Vec<String>,
    /// Whether it accepts `sensitive`, which is then set when a declaration holds a secret.
    pub sensitive: bool,
}

impl Kind {
    pub fn of<R: Resource>() -> Self {
        let actions = R::ACTIONS.iter().map(ToString::to_string).collect();
        Self::new(R::TYPE, actions, schema::<R>(), schema::<R::Handle>())
    }

    pub fn new(name: &str, actions: Vec<String>, mut params: Value, handle: Value) -> Self {
        let meta = schema::<MetaParams>();
        if let (Some(into), Some(from)) = (
            params["properties"].as_object_mut(),
            meta["properties"].as_object(),
        ) {
            into.extend(from.clone());
            for name in from.keys() {
                into[name]["x-meta"] = true.into();
            }
        }
        let properties = handle["properties"].as_object();
        Self {
            name: name.to_string(),
            actions,
            properties: properties
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default(),
            sensitive: params["properties"].get("sensitive").is_some(),
            params,
            handle,
        }
    }
}

/// A method on a handle, such as `svc.restart`. Only used to describe handles.
#[derive(JsonSchema)]
#[schemars(extend("x-action" = true, "x-luau" = "() -> ()"))]
pub struct Action {}

/// Metaparameters every resource accepts: they mean the same on each, and are about how
/// Caravel treats the resource. Only used to describe them; the engine removes them before
/// the resource sees its parameters. One that only some resources accept is a field of
/// those, marked `x-meta`.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct MetaParams {
    /// A function, such as `svc.reload`, or a list of functions, to run once at the end
    /// of the run if this resource changed.
    #[schemars(extend("x-luau" = "OnChange", "x-type" = "function or list"))]
    on_change: Option<Action>,
}

/// The struct implementing this is the resource's parameter table. Its doc comment and
/// those of its fields are the user documentation.
pub trait Resource: DeserializeOwned + JsonSchema {
    /// The table a declaration returns: documented properties, and [`Action`] fields
    /// for the methods.
    type Handle: JsonSchema;

    /// Name under `caravel.core`.
    const TYPE: &'static str;

    /// Methods on the handle, such as `restart`.
    const ACTIONS: &'static [&'static str] = &[];

    /// Explain a wrong parameter type better than deserialization can.
    fn check_params(_params: &mlua::Table) -> Result<()> {
        Ok(())
    }

    /// What an action would do now. Must not change anything.
    fn check_action(&self, _ctx: &Context, _action: &str) -> Result<Vec<Change>> {
        Ok(vec![])
    }

    /// Carry out the changes `check_action` found. May return extra properties for Lua.
    fn apply_action(&self, _action: &str, _changes: &[Change]) -> Result<State> {
        Ok(State::new())
    }

    /// Human-readable identity, used in output and reports.
    fn name(&self) -> String;

    /// Declaring the same key twice is an error.
    fn keys(&self) -> Vec<String> {
        vec![self.name()]
    }

    /// The start of every key that only this declaration may have, as it removes what
    /// others would add.
    fn exclusive(&self) -> Option<String> {
        None
    }

    /// The directory this deletes everything else from, and the folder of what may stay.
    fn purges(&self, _ctx: &Context) -> Option<(PathBuf, PathBuf)> {
        None
    }

    /// Reject invalid parameters before touching the system.
    fn validate(&self) -> Result<()>;

    /// Compare the system with the manifest. Must not change what is managed, and in check
    /// mode nothing at all.
    fn check(&self, ctx: &Context) -> Result<Vec<Change>>;

    /// Make the changes `check` found. May return extra properties for Lua.
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<State>;

    /// Properties of the resource as it is now, returned to Lua.
    fn state(&self) -> Result<State>;
}

/// One declared resource, whatever its type: how the engine sees every [`Resource`].
pub trait Instance {
    fn name(&self) -> String;
    fn keys(&self) -> Vec<String>;
    fn exclusive(&self) -> Option<String>;
    fn purges(&self, ctx: &Context) -> Option<(PathBuf, PathBuf)>;
    fn check(&self, ctx: &Context) -> Result<Vec<Change>>;
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<State>;
    fn state(&self) -> Result<State>;
    fn check_action(&self, ctx: &Context, action: &str) -> Result<Vec<Change>>;
    fn apply_action(&self, action: &str, changes: &[Change]) -> Result<State>;
}

impl<R: Resource> Instance for R {
    fn name(&self) -> String {
        Resource::name(self)
    }
    fn keys(&self) -> Vec<String> {
        Resource::keys(self)
    }
    fn exclusive(&self) -> Option<String> {
        Resource::exclusive(self)
    }
    fn purges(&self, ctx: &Context) -> Option<(PathBuf, PathBuf)> {
        Resource::purges(self, ctx)
    }
    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        Resource::check(self, ctx)
    }
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<State> {
        Resource::apply(self, ctx, changes)
    }
    fn state(&self) -> Result<State> {
        Resource::state(self)
    }
    fn check_action(&self, ctx: &Context, action: &str) -> Result<Vec<Change>> {
        Resource::check_action(self, ctx, action)
    }
    fn apply_action(&self, action: &str, changes: &[Change]) -> Result<State> {
        Resource::apply_action(self, action, changes)
    }
}
