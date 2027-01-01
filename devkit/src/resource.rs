//! What a resource is.

use std::borrow::Cow;
use std::cell::RefCell;
use std::fmt::Display;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::common::SENSITIVE;

/// A type of resource. The struct that implements this holds the parameters of one declaration,
/// and is named as in manifests: `Login` in the module `web` is `caravel.web.Login`.
///
/// Derive `Deserialize` and `JsonSchema` for it, with `#[serde(deny_unknown_fields)]`. The comments
/// on it and its fields are the documentation that people read. An `Option` is a parameter that
/// one can leave out, and so is a field with `#[serde(default)]`. Every resource takes `on_change`,
/// without a field for it. One with a [`Sensitive`] field takes `sensitive`.
///
/// Caravel starts the program again for every step, so nothing is kept between two methods, apart
/// from what is on the system.
pub trait Resource: DeserializeOwned + JsonSchema {
    /// What a declaration returns: a struct with documented properties, and an [`Action`] for each
    /// method. `()` if there is nothing. `changed` is added for you.
    type Handle: Serialize + JsonSchema;

    /// How long one step may take.
    const TIMEOUT: Duration = Duration::from_secs(300);

    /// The parameters that say which one it is, such as `&["user"]`. With these, code can read one without managing it, as
    /// in `caravel.web.Login.get{ user = "blackbeard" }`. Without any, there is no `get`.
    /// With them, it needs [`Self::exists`] too.
    const NAMED_BY: &'static [&'static str] = &[];

    /// Values for the other parameters that a declaration must have, so that it is valid when code only reads it, as in
    /// `json!({ "shell": "" })`. `exists` and `state` must not use them.
    fn get_with() -> Value {
        json!({})
    }

    /// What it is called in output and reports. Must not hold anything secret.
    fn name(&self) -> String;

    /// What it manages. No two may be the same in one declaration, such as in a list of names.
    fn keys(&self) -> Vec<String> {
        vec![self.name()]
    }

    /// The files and folders that it creates or changes, as absolute paths. A `File` with
    /// `purge = true` deletes what is neither in its `source` nor in its `keep`, so Caravel refuses to purge a folder that
    /// one of these is in, before anything is changed. Leave out what it removes: with
    /// `ensure = "absent"`, that is everything. Do not look at the system, as `caravel validate` asks
    /// for this too, on other machines. These paths are shown in messages, so they must not hold
    /// anything secret.
    fn writes(&self) -> Vec<PathBuf> {
        vec![]
    }

    /// Refuse parameters that cannot be right, before anything looks at the system. Also runs in
    /// `caravel validate`, on other machines.
    fn validate(&self) -> Result<()> {
        Ok(())
    }

    /// Find what differs from the declaration, and change nothing. `--check` stops here.
    fn check(&self, ctx: &Context) -> Result<Vec<Change>>;

    /// Make it as declared. Only runs if `check` found something.
    fn apply(&self, ctx: &Context) -> Result<()>;

    /// The properties as they are now. Called when the code asks for one.
    fn state(&self) -> Result<Self::Handle>;

    /// Whether it exists, for `get`, which is an error if it does not. A resource with [`Self::NAMED_BY`] does not compile without this.
    fn exists(&self) -> Result<bool> {
        // This is only compiled for a resource that has no `exists` of its own.
        const {
            assert!(
                Self::NAMED_BY.is_empty(),
                "a resource with `NAMED_BY` can be read with `get`, so it also needs `exists`, which says whether it is there"
            );
        }
        Ok(true)
    }

    /// What a method would do now, and change nothing. Without this, it always does something.
    fn check_action(&self, _ctx: &Context, action: &str) -> Result<Vec<Change>> {
        Ok(vec![Change::new(
            action.to_string(),
            Value::Null,
            Value::Null,
        )])
    }

    /// Carry out a method. Only runs if `check_action` found something to do.
    fn apply_action(&self, _ctx: &Context, action: &str) -> Result<()> {
        bail!("{action} is not implemented")
    }

    /// Read and validate parameters, as Caravel does. For tests:
    /// `Login::declare(json!({ "user": "blackbeard" }))`.
    fn declare(params: Value) -> Result<Self> {
        let sensitive = params["sensitive"] == true;
        let resource: Self =
            serde_path_to_error::deserialize(params).map_err(|e| match sensitive {
                // The message could quote a value.
                true => anyhow!("invalid parameters (details hidden because sensitive is set)"),
                false => anyhow!("invalid parameters: {e}"),
            })?;
        resource.validate()?;
        Ok(resource)
    }
}

/// How this run goes. `Context::default()` is that of a plain `caravel apply`, for tests.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    /// Check mode: report differences, change nothing.
    pub check: bool,
    /// Show content diffs on screen.
    pub diff: bool,
    /// An earlier resource in this check run would have changed something.
    pub pending: bool,
    /// The declaration being run holds a decrypted secret.
    pub secret: bool,
    /// In a module: the declaration is `sensitive`.
    pub sensitive: bool,
    #[serde(skip)]
    #[doc(hidden)]
    pub shown: RefCell<Vec<String>>,
    #[serde(skip)]
    #[doc(hidden)]
    pub warnings: RefCell<Vec<String>>,
    #[serde(skip)]
    #[doc(hidden)]
    pub kept: RefCell<Map<String, Value>>,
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

    /// Have Caravel print a diff.
    pub(crate) fn show(&self, diff: String) {
        self.shown.borrow_mut().push(diff);
    }

    /// Have Caravel print a warning, for something that is probably wrong but may be meant. A
    /// decrypted secret in it is hidden, but a `sensitive` declaration does not hide the warning, so
    /// leave out what that is about.
    pub fn warn(&self, text: impl Into<String>) {
        self.warnings.borrow_mut().push(text.into());
    }

    /// Set a property that says what this run did, such as the files that were deleted. Call it in `check`, for what would be
    /// done, and in `apply`. Its field in the [`Resource::Handle`] is an `Option` with
    /// `#[schemars(extend("x-kept" = true))]`, and `None` in [`Resource::state`]: all other properties are read again
    /// whenever the code asks for them.
    pub fn keep(&self, property: &str, value: impl Into<Value>) {
        self.kept.borrow_mut().insert(property.into(), value.into());
    }

    /// The warnings to print.
    pub fn take_warnings(&self) -> Vec<String> {
        self.warnings.take()
    }

    /// The diffs to print.
    pub fn take_shown(&self) -> Vec<String> {
        self.shown.take()
    }
}

/// One difference between the system and the manifest.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Change {
    /// The parameter that differed, such as `content` or `mode`, or what was done:
    /// `command`, `restart`, `reload` or `daemon-reload`. For an `AuthorizedKey` also `added` and
    /// `removed`, with the number of keys in `new`. `unknown`, in check mode, if a parameter has a value that depends on
    /// an earlier change, so that nobody can tell yet what would change.
    pub property: Cow<'static, str>,
    /// Which member, when one declaration covers several (a package list, or a
    /// folder of files).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Before. File content appears only as a SHA-256 hash, or `"(sensitive)"`.
    pub old: Value,
    /// After, or in check mode what it would be. For a `File` that is downloaded without a
    /// `sha256`, `content` is the address, as the hash is not known yet.
    pub new: Value,
}

impl Change {
    /// `property` went from `old` to `new`. Both are printed and end up in reports.
    pub fn new(
        property: impl Into<Cow<'static, str>>,
        old: impl Into<Value>,
        new: impl Into<Value>,
    ) -> Self {
        Self {
            property: property.into(),
            item: None,
            old: old.into(),
            new: new.into(),
        }
    }

    /// Say which of several things in one declaration this is about.
    pub fn of(mut self, item: &str) -> Self {
        self.item = Some(item.to_string());
        self
    }
}

/// A method on a handle, such as `svc.restart`: a field of [`Resource::Handle`], which is `Action`
/// in the value that [`Resource::state`] returns.
#[derive(Serialize, JsonSchema, Debug, Default, Clone, Copy, PartialEq)]
#[schemars(extend("x-action" = true, "x-luau" = "() -> ()"))]
pub struct Action;

/// Keep what this holds off the screen and out of reports: contents and their hashes, diffs,
/// commands and what they print. `(sensitive)` takes their place, and errors leave out the details.
/// The name and path stay. The old
/// version of a file is still kept for `caravel history`, where only root can read it. A decrypted
/// secret turns this on by itself.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, Copy, PartialEq)]
#[serde(transparent)]
#[schemars(extend("x-meta" = true))]
pub struct Sensitive(bool);

impl Sensitive {
    pub fn is_on(self) -> bool {
        self.0
    }

    /// `text`, or `(sensitive)` if this is on. For what your own messages and changes say.
    pub fn hide(self, text: impl Display) -> String {
        match self.0 {
            true => SENSITIVE.to_string(),
            false => text.to_string(),
        }
    }
}

impl From<bool> for Sensitive {
    fn from(on: bool) -> Self {
        Self(on)
    }
}

/// A parameter with the path of a file in the project that uses the module. A relative one starts
/// at the base of that project, and is absolute by the time you see it. An address such as
/// `https://...` is left as it is.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, PartialEq)]
#[serde(transparent)]
#[schemars(extend("x-luau" = "Path", "x-type" = "path"))]
pub struct ProjectPath(PathBuf);

impl Deref for ProjectPath {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for ProjectPath {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

/// The JSON schema of `T`, with the types it uses written out in place.
pub fn schema<T: JsonSchema>() -> Value {
    SchemaSettings::default()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}
