//! The interface every resource implements.
//!
//! The engine calls [`Resource::check`] to find differences and calls
//! [`Resource::apply`] only when there are some and check mode is off. A resource
//! therefore cannot change the system during check mode, as long as `check` only reads.
//! The one exception is `Package`, which may refresh the package index in `check`, as that
//! decides what there is to change. It does not in check mode.

#[cfg(test)]
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Result, bail};
pub use caravel_devkit::{Action, Sensitive, schema};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::DeserializeOwned;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value, json};

use self::purge::{Files, Stays};
use crate::history::History;
use crate::report::Change;
use crate::schema::{Field, fields};
use crate::secrets::Session;

pub mod account;
pub mod archive;
pub mod authorized_key;
pub mod common;
pub mod cron;
pub mod exec;
pub mod file;
pub mod file_line;
pub mod git_repo;
pub mod mount;
pub mod package;
pub mod package_repo;
pub mod purge;
pub mod selinux;
pub mod service;
pub mod sysctl;
pub mod timer;

pub struct Context {
    /// What modules in Rust know of it too, such as `check` and `diff`.
    pub shared: caravel_devkit::Context,
    /// Directory of the manifest, for resolving relative `source` paths.
    pub base_dir: PathBuf,
    /// Decrypts `.age` sources.
    pub secrets: Rc<Session>,
    /// Keeps files before they are replaced or deleted.
    pub history: Rc<History>,
    /// Keeps a purge from deleting the file of another declaration.
    pub files: Rc<Files>,
}

impl Deref for Context {
    type Target = caravel_devkit::Context;

    fn deref(&self) -> &Self::Target {
        &self.shared
    }
}

impl DerefMut for Context {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.shared
    }
}

impl Context {
    /// Print a warning, as [`caravel_devkit::Context::warn`] has it printed for modules.
    pub fn warn(&self, text: impl AsRef<str>) {
        // Names may hold a secret too.
        complain!(
            "{} {}",
            crate::output::warning(),
            self.secrets.mask(text.as_ref())
        );
    }

    /// For a resource applying a `File` of its own, whose differences were already shown.
    pub fn quiet(&self) -> Self {
        Self {
            shared: caravel_devkit::Context {
                secret: self.secret,
                ..Default::default()
            },
            base_dir: self.base_dir.clone(),
            secrets: Rc::clone(&self.secrets),
            history: Rc::clone(&self.history),
            files: Rc::clone(&self.files),
        }
    }
}

/// The properties of a handle, by name. One without a value is not there, and neither are methods.
pub type State = Map<String, Value>;

/// The properties in a handle that was written as JSON.
pub fn properties(handle: Value) -> Result<State> {
    match handle {
        Value::Object(mut state) => {
            // A method is written as nothing too: see [`Action`].
            state.retain(|_, value| !value.is_null());
            Ok(state)
        }
        // A resource in Rust that returns `()`.
        Value::Null => Ok(State::new()),
        _ => bail!("a handle must be a struct with named fields"),
    }
}

/// A property of a [`Resource::Handle`] that is not in what [`Resource::state`] returns, as it takes a look of its own.
/// [`Resource::read`] takes it.
pub struct Asked<T>(PhantomData<T>);

impl<T> Default for Asked<T> {
    fn default() -> Self {
        Self(PhantomData)
    }
}

impl<T> Serialize for Asked<T> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_none()
    }
}

impl<T: JsonSchema> JsonSchema for Asked<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("Asked_{}", T::schema_name()).into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let mut schema = Option::<T>::json_schema(generator);
        schema.insert(ASKED.into(), true.into());
        schema
    }
}

const ASKED: &str = "x-asked";
/// Marks a property that says what the run did, so that nothing can be read again.
const KEPT: &str = "x-kept";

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
            $crate::resource::selinux::SelinuxLabel,
            $crate::resource::selinux::SelinuxPort,
            $crate::resource::selinux::SelinuxBoolean,
            $crate::resource::account::Group,
            $crate::resource::account::User,
            $crate::resource::authorized_key::AuthorizedKey
        )
    };
}
pub(crate) use each_resource;

/// A type of resource, as the engine and the documentation see it.
#[derive(Clone)]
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
    /// Those of type [`Asked`].
    pub asked: Vec<String>,
    /// Those that say what the run did, such as `stdout`. All others are read when the code asks.
    pub kept: Vec<String>,
    /// See [`Resource::NAMED_BY`].
    pub named_by: Vec<String>,
    /// See [`Resource::get_with`].
    pub get: Option<Value>,
    /// Whether it accepts `sensitive`, which is then set when a declaration holds a secret.
    pub sensitive: bool,
}

impl Kind {
    /// The parameters that `get` takes, with their schemas.
    pub fn names(&self) -> Vec<Field> {
        let mut all = fields(&self.params);
        all.retain(|f| self.named_by.contains(&f.name));
        all
    }

    pub fn of<R: Resource>() -> Self {
        Self {
            named_by: R::NAMED_BY.iter().map(ToString::to_string).collect(),
            get: R::get_with(),
            ..Self::new(R::TYPE, schema::<R>(), schema::<R::Handle>())
        }
    }

    /// From the schemas of what it takes and of what it returns, to which this adds what is the same for all.
    pub fn new(name: &str, mut params: Value, mut handle: Value) -> Self {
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
        let marked = |mark: &str| {
            let properties = handle["properties"].as_object().into_iter().flatten();
            let marked = properties.filter(|(_, schema)| schema[mark] == true);
            marked.map(|(name, _)| name.clone()).collect()
        };
        let (actions, asked, kept) = (marked("x-action"), marked(ASKED), marked(KEPT));
        // A module in Luau has said what it means there.
        if handle["properties"].get("changed").is_none() {
            let usual = "Whether it changed, or in check mode would change.";
            let means = handle["x-changed"].as_str().unwrap_or(usual);
            handle["properties"]["changed"] = json!({ "type": "boolean", "description": means });
            match handle["required"].as_array_mut() {
                Some(required) => required.push("changed".into()),
                None => handle["required"] = json!(["changed"]),
            }
        }
        let properties = handle["properties"].as_object();
        Self {
            name: name.to_string(),
            actions,
            properties: properties
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default(),
            asked,
            kept,
            named_by: vec![],
            get: None,
            sensitive: params["properties"].get("sensitive").is_some(),
            params,
            handle,
        }
    }
}

/// What a text property reads as while the system is not looked at.
pub const UNKNOWN: &str = "(unknown)";

/// A value of the type in `schema`, for a property whose own is not known.
fn stand_in(schema: &Value) -> Value {
    if let Some(known) = schema.get("x-unknown") {
        return known.clone();
    }
    // One of several texts must be one of these, or whatever takes it would refuse it.
    let first = [
        &schema["enum"][0],
        &schema["const"],
        &schema["oneOf"][0]["const"],
    ];
    if let Some(text) = first.iter().find(|v| v.is_string()) {
        return (*text).clone();
    }
    match schema["type"].as_str() {
        Some("string") => UNKNOWN.into(),
        // Nothing can be divided by 0, and it is no port and no size.
        Some("integer" | "number") => 1.into(),
        Some("boolean") => false.into(),
        Some("array") => Value::Array(vec![]),
        Some("object") => Value::Object(stand_ins(schema)),
        _ => Value::Null,
    }
}

/// The same for each property that an object always has.
fn stand_ins(schema: &Value) -> Map<String, Value> {
    let required = schema["required"].as_array().into_iter().flatten();
    let named = required.filter_map(Value::as_str);
    let all = named.map(|name| (name.to_string(), stand_in(&schema["properties"][name])));
    all.filter(|(_, value)| !value.is_null()).collect()
}

impl Kind {
    /// What the properties that a declaration always has read as while the system is not looked at, as in
    /// `caravel validate`: code that goes through a list or puts text together must work then too.
    pub fn stand_ins(&self) -> Map<String, Value> {
        stand_ins(&self.handle)
    }

    /// The properties that are text, if they are there.
    pub fn texts(&self) -> Vec<String> {
        let is_text = |schema: &Value| match &schema["type"] {
            Value::Array(types) => types.iter().any(|t| t == "string"),
            one => one == "string",
        };
        let all = self.handle["properties"].as_object().into_iter().flatten();
        all.filter(|(_, schema)| is_text(schema))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether a property is a list.
    pub fn is_list(&self, name: &str) -> bool {
        match &self.handle["properties"][name]["type"] {
            Value::Array(types) => types.iter().any(|t| t == "array"),
            one => one == "array",
        }
    }

    /// Whether it is from a module, such as `apache.VirtualHost`.
    pub fn in_module(&self) -> bool {
        self.name.contains('.')
    }
}

/// Metaparameters every resource accepts: they mean the same on each, and are about how
/// Caravel treats the resource. Only used to describe them; the engine removes them before
/// the resource sees its parameters. One that only some resources accept is a field of
/// those with a type marked `x-meta`, such as [`Sensitive`], which also has its documentation.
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
    /// The table a declaration returns: documented properties, and an [`Action`] for each method.
    /// `changed` is added for you.
    type Handle: Serialize + JsonSchema;

    /// Name under `caravel.core`.
    const TYPE: &'static str;

    /// The parameters that say which one it is, such as `path`.
    const NAMED_BY: &'static [&'static str];

    /// Values for the other parameters that a declaration must have, so that it is valid when code only reads it, with `get`. `exists` and
    /// `state` must not use them. `None` if there is nothing to read.
    fn get_with() -> Option<Value>;

    /// Explain a wrong parameter type better than deserialization can.
    fn check_params(_params: &mlua::Table) -> Result<()> {
        Ok(())
    }

    /// What an action would do now. Must not change anything.
    fn check_action(&self, _ctx: &Context, action: &str) -> Result<Vec<Change>> {
        bail!("{action} is not implemented")
    }

    /// Carry out the changes `check_action` found.
    fn apply_action(&self, action: &str, _changes: &[Change]) -> Result<()> {
        bail!("{action} is not implemented")
    }

    /// Human-readable identity, used in output and reports.
    fn name(&self) -> String;

    /// What tells it from every other resource of its type, to remember that its `on_change` is still
    /// to run. Only its hash is stored.
    fn identity(&self) -> String {
        self.name()
    }

    /// What it manages, to tell whether an exact declaration or a purge would delete it.
    fn keys(&self) -> Vec<String> {
        vec![self.name()]
    }

    /// The start of every key that only this declaration may have, as it removes what
    /// others would add.
    fn exclusive(&self) -> Option<String> {
        None
    }

    /// The files and folders that it creates or changes, by the paths in the declaration, so that a
    /// purge of a folder they are in is refused before anything is done. Not what it removes, and
    /// without looking at the system, as `caravel validate` asks for it too.
    fn writes(&self) -> Vec<PathBuf> {
        vec![]
    }

    /// The directory this deletes everything else from, and what stays. Fails if nobody can tell what should stay.
    fn purges(&self, _ctx: &Context) -> Result<Option<(PathBuf, Stays)>> {
        Ok(None)
    }

    /// The files it takes its content from. One with a relative path is part of the project, so
    /// it must be there, also when validating.
    fn sources(&self) -> Vec<&Path> {
        vec![]
    }

    /// Whether it gives a secret to a command, whose output then counts as one too.
    fn passes_secret(&self, _secrets: &Session) -> bool {
        false
    }

    /// Reject invalid parameters before touching the system.
    fn validate(&self) -> Result<()>;

    /// Compare the system with the manifest. Must not change what is managed, and in check
    /// mode nothing at all.
    fn check(&self, ctx: &Context) -> Result<Vec<Change>>;

    /// Make the changes `check` found.
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()>;

    /// The properties as they are now, for Lua. Called when the code asks for one, so leave out what is slow: see
    /// [`Asked`].
    fn state(&self) -> Result<Self::Handle>;

    /// Whether it is there at all, for `get`. `state` has its properties.
    fn exists(&self, state: &State) -> Result<bool> {
        Ok(state.get("ensure").is_some_and(|e| e != "absent"))
    }

    /// A property of type [`Asked`] as it is now, or `Value::Null`. `warn` tells the user why there is none, if that is
    /// not to be expected.
    fn read(&self, property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        bail!("{property} is not implemented")
    }

    /// Whether a property surely stays as it is when this changes. Without this, a check says of every property that only a real run knows it,
    /// once anything would change. Not asked for the one that changes, nor if all of the resource comes or goes.
    fn stays(_property: &str, _change: &Change) -> bool {
        false
    }

    /// The files that its properties are about, so that in check mode they are not known once another declaration would
    /// change one of them.
    fn looks_at(&self) -> Vec<PathBuf> {
        vec![]
    }
}

/// One declared resource, whatever its type: how the engine sees every [`Resource`]. Nothing has a default here, as an
/// implementation that forgets one would not be noticed.
pub trait Instance {
    fn name(&self) -> String;
    fn identity(&self) -> String;
    fn keys(&self) -> Vec<String>;
    fn exclusive(&self) -> Option<String>;
    fn writes(&self) -> Vec<PathBuf>;
    fn purges(&self, ctx: &Context) -> Result<Option<(PathBuf, Stays)>>;
    fn sources(&self) -> Vec<&Path>;
    fn passes_secret(&self, secrets: &Session) -> bool;
    fn check(&self, ctx: &Context) -> Result<Vec<Change>>;
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()>;
    fn state(&self) -> Result<State>;
    fn exists(&self) -> Result<bool>;
    fn read(&self, property: &str, warn: &dyn Fn(String)) -> Result<Value>;
    fn stays(&self, property: &str, change: &Change) -> bool;
    fn looks_at(&self) -> Vec<PathBuf>;
    fn check_action(&self, ctx: &Context, action: &str) -> Result<Vec<Change>>;
    fn apply_action(&self, action: &str, changes: &[Change]) -> Result<()>;
}

impl<R: Resource> Instance for R {
    fn name(&self) -> String {
        Resource::name(self)
    }
    fn identity(&self) -> String {
        Resource::identity(self)
    }
    fn keys(&self) -> Vec<String> {
        Resource::keys(self)
    }
    fn exclusive(&self) -> Option<String> {
        Resource::exclusive(self)
    }
    fn writes(&self) -> Vec<PathBuf> {
        Resource::writes(self)
    }
    fn purges(&self, ctx: &Context) -> Result<Option<(PathBuf, Stays)>> {
        Resource::purges(self, ctx)
    }
    fn sources(&self) -> Vec<&Path> {
        Resource::sources(self)
    }
    fn passes_secret(&self, secrets: &Session) -> bool {
        Resource::passes_secret(self, secrets)
    }
    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        Resource::check(self, ctx)
    }
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
        Resource::apply(self, ctx, changes)
    }
    fn state(&self) -> Result<State> {
        properties(serde_json::to_value(Resource::state(self)?)?)
    }
    fn exists(&self) -> Result<bool> {
        Resource::exists(self, &Instance::state(self)?)
    }
    fn read(&self, property: &str, warn: &dyn Fn(String)) -> Result<Value> {
        Resource::read(self, property, warn)
    }
    fn stays(&self, property: &str, change: &Change) -> bool {
        R::stays(property, change)
    }
    fn looks_at(&self) -> Vec<PathBuf> {
        Resource::looks_at(self)
    }
    fn check_action(&self, ctx: &Context, action: &str) -> Result<Vec<Change>> {
        Resource::check_action(self, ctx, action)
    }
    fn apply_action(&self, action: &str, changes: &[Change]) -> Result<()> {
        Resource::apply_action(self, action, changes)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// As in a module in Rust.
    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct Handle {
        name: String,
        users: Vec<String>,
        homes: BTreeMap<String, String>,
        size: u64,
        open: bool,
        lead: Lead,
        note: Option<String>,
        run: Action,
    }

    #[derive(JsonSchema)]
    #[allow(dead_code)]
    struct Lead {
        name: String,
        phone: Option<String>,
    }

    #[test]
    fn what_is_always_there_has_a_value_without_looking() {
        let known = Value::Object(stand_ins(&schema::<Handle>()));
        let wanted = json!({
            "name": UNKNOWN, "users": [], "homes": {}, "size": 1, "open": false,
            "lead": { "name": UNKNOWN },
        });
        assert_eq!(known, wanted);
    }
}
