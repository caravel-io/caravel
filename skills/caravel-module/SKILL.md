---
name: caravel-module
description: Write, test, document and release a module for Caravel, in Luau or in Rust, so that manifests can use a new resource such as caravel.web.Login. Use when a task needs a Caravel resource that does not exist yet, or changes the code of a module.
---

# Writing modules for Caravel

A module adds resources to Caravel, such as `caravel.web.Login{ ... }`. This is every step from nothing to a
release. For how to write manifests, print the other skill with `caravel ai skill manifest`.

## Rules that always hold

1. **Idempotent.** Once the system is as declared, `check` finds nothing, and applying again changes nothing. Always prove
   it: run `caravel module test`, which applies each example twice in a container, or apply twice yourself: the second run must say `0 changed`. Deviate only if the user wants that, and document it.
2. **`check` changes nothing**, on disk or anywhere else. It runs with `--check`, also on production servers.
3. **It runs as root.** Treat parameters, files that users can write and answers from the network as input that may be hostile.
   See "Security".
4. **Change only what the resource is about.** Leave the other lines of a file, and settings nobody declared, alone.
5. **Every parameter, property and method has a comment**, and every resource an example. They are the documentation. In examples, each parameter has a line of its own, and the `=` are aligned.
6. Never apply a module to the user's own machine to try it. Use a container or another machine that can be thrown away, and
   `caravel lint` or `--check` otherwise. Publish or push only if the user asks for it.

## Step 1: Decide which kind

| The job | What to write |
|---|---|
| Existing resources do it, in one place | No module. Write a manifest, or a function in it |
| Existing resources do it, and it is needed several times or should have checked parameters | A module in Luau |
| One command that can say whether it is needed | An `Exec` with `creates`, `unless` or `onlyif`, inside a module in Luau |
| Comparing needs real code: hashes, formats, an API, one entry in a file that others change too | A module in Rust |

Start with Luau if in doubt. Both kinds can be in one module, and whoever uses it sees no difference. Read what exists first, with the
other skill: `File`, `FileLine`, `Exec`, `Package`, `Service`, `Timer`, `User` and more.

## Step 2: Create it

Work in a project, which is a folder with a `Caravel.toml`. For a new one, run `caravel init my-project --bare`. Then, in it:

```sh
caravel module new-resource web.Site           # in Luau: modules/web/Site.cvl
caravel module new-resource web.Login --rust   # in Rust: modules/web/src/login.rs, src/main.rs, Cargo.toml
```

`web` is the module and `Login` the resource. The module's name has small letters, digits and `_`, and the resource begins with a
capital. The command adds the module to `[dependencies]` in `Caravel.toml`, so a manifest needs no `require`. A second resource is made
the same way. For one more in Rust, the command prints the two pieces to add to `src/main.rs`.

If the module will have a git repository of its own, start with that instead, and leave out the module's name after it:

```sh
caravel init caravel-web --module web --yes
cd caravel-web
caravel module new-resource Login --rust
```

## A module in Luau

The file ends with a function that declares other resources. This is what `new-resource` writes, for `web.Site`:

<!-- BEGIN GENERATED: luau -->
````lua,ignore
-- caravel.web.Site: a resource of your own, made from other resources.
--
-- This example works as it is. Change it to do what you need, and remove the comments that
-- start with two dashes. Those with three are the documentation: your editor shows them, and
-- `caravel module build web` makes a page of them.
--
-- The most important rule is that a resource is idempotent: once the system is as declared, applying it
-- again changes nothing. The built-in resources are, except an `Exec` without `creates`, `unless` or
-- `onlyif`. `caravel module test web` tries it, by applying twice in a container.
--
-- Guide: https://caravel-io.github.io/caravel/guide/modules/#writing-a-module

-- `caravel lint` runs the example in this comment, so that it keeps working.

--- Describe the resource here, with an example of how to use it.
---
--- ```lua
--- caravel.web.Site{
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

--- What a declaration returns, for use in the manifest: `local x = caravel.web.Site{...}`,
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

  -- Declare any resources you need, in the order in which they should run. A relative `source` or `template`, such as
  -- "templates/x.tmpl", starts at the folder this file is in.
  local file = caravel.core.File{
    path    = "/tmp/" .. p.name .. ".txt",
    content = greeting .. "\n",
  }

  -- What the manifest gets. `changed` is added for you: it is true if anything above changed.
  return {
    path = file.path,
  }
end
````
<!-- END GENERATED -->

- `source`, `template` and `require` in it start at the module's folder. A parameter of the type `Path` starts at the project of whoever
  uses the module.
- Declare resources only inside of the function. Refuse a value with `error("port 22 is for SSH")`.
- A method is a function in what it returns, such as `reload = service.reload`, with the type `() -> ()` in `Returns`.
- Defaults that depend on the system go in `data/defaults.cvl`, which chooses by `facts.os.family`.
- There is nothing to compile. Go on with "Step 4".

## A module in Rust

Only the machine where it is written needs Rust. Servers need only Caravel. On Debian or Ubuntu:

```sh
apt-get update && apt-get install -y gcc libc6-dev curl
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
. ~/.cargo/env
rustup target add $(uname -m)-unknown-linux-musl
```

### The files that `new-resource --rust` writes

**`Cargo.toml`**. Add other crates with `cargo add --manifest-path modules/web/Cargo.toml NAME`. They must work with the target `musl`, so
prefer crates in pure Rust, such as `rustls` rather than OpenSSL.

<!-- BEGIN GENERATED: cargo -->
````toml
[package]
name = "web"
# Nobody sees this version. A module gets its versions from the tags of its git repository.
version = "0.0.0"
edition = "2024"
# Never upload this to crates.io by accident. Modules are not shared there.
publish = false

# Makes this a project of its own for cargo, also when it is inside another one.
[workspace]

[dependencies]
# What a module needs from Caravel: the `Resource` trait, and helpers for files and commands. `bail!`,
# `Result` and `json!` come with it too.
caravel-devkit = "0.1"
# Describes your parameters and their comments, for the documentation, editors and error messages.
# This is what `JsonSchema` in `derive` uses.
schemars = "1"
# Reads the parameters from a manifest and hands the properties back. This is what `Deserialize` and
# `Serialize` in `derive` use.
serde = { version = "1", features = ["derive"] }

[profile.release]
# Leave out the names that only a debugger needs, which makes the program much smaller.
strip = true
````
<!-- END GENERATED -->

**`src/main.rs`**

<!-- BEGIN GENERATED: main -->
````rust
//! The program of the module web. Caravel starts it to look at the system and to change it.

// Each resource has a file of its own.
mod login;

use caravel_devkit::prelude::*;

// The list of resources that the module has. For another one, add its `mod` above and one more
// `.resource::<...>()` here. `run` answers what Caravel asks, so there is nothing else to do.
fn main() -> ExitCode {
    Module::new().resource::<login::Login>().run()
}
````
<!-- END GENERATED -->

**`src/login.rs`**, the resource. Keep its structure, and replace what is about the greeting:

<!-- BEGIN GENERATED: rust -->
````rust
//! caravel.web.Login: a resource of your own, in Rust.
//!
//! This example keeps a file with a greeting. It works as it is. Change it to do what you need.
//!
//! The most important rule is that a resource is idempotent: once the system is as declared, `check`
//! finds nothing, and applying it again changes nothing. `caravel module test web` tries
//! that, by applying the example twice in a container.
//!
//! Guide: https://caravel-io.github.io/caravel/guide/modules/#writing-a-module-in-rust

// Everything that a resource usually needs: `Resource`, `Context`, `Change`, `File`, `command`,
// `Result`, `bail!` and more.
use caravel_devkit::prelude::*;

// The comments with three slashes, on this struct, its fields and those of `Handle`, are the
// documentation. Editors show them as hints, and `caravel module build web` makes a page of them.
// The first paragraph is the summary. The example at the end is run by `caravel lint`, so that it
// keeps working.

/// Describe the resource here, with an example of how to use it.
///
/// ```lua
/// caravel.web.Login{
///   path     = "/tmp/example",
///   greeting = "ahoy",
/// }
/// ```
#[derive(Deserialize, JsonSchema)]
// Makes a misspelled parameter an error. Without it, nobody would notice.
#[serde(deny_unknown_fields)]
pub struct Login {
    /// Describe each parameter above it. This one is required.
    path: PathBuf,
    /// An `Option` can be left out. Say what it defaults to: `"hello"`.
    greeting: Option<String>,
    // More types that you can use:
    //   port: Option<u16>             a number, which is refused if it does not fit
    //   names: Vec<String>            a list
    //   #[serde(default)]
    //   ensure: Ensure                "present" or "absent"
    //   #[serde(default)]
    //   sensitive: Sensitive          needed for a resource that can be given a secret
    //   page: Option<ProjectPath>     a file in the project that uses this module
    //
    // `on_change` works on every resource, so do not add it here.
}

/// What a declaration returns, such as `x.length` after `local x = caravel.web.Login{...}`.
// If there is nothing to return, remove this struct, use `type Handle = ();` below, and have `state`
// return `Ok(())`. `changed` is always there, so do not add it here.
#[derive(Serialize, JsonSchema)]
pub struct Handle {
    /// Size of the file in bytes, or `nil` if there is none.
    length: Option<usize>,
}

// Functions of your own, for what `check` and `apply` both need. If both get it from the same place,
// they cannot disagree about what the system should be like.
impl Login {
    /// The file that this resource manages, and the permissions it should have.
    // `File` comes with the devkit. Use it instead of `std::fs`: it replaces a file in one step, keeps
    // what you do not set, shows diffs, and refuses a path that another user could redirect with a link.
    fn file(&self) -> File {
        File::at(&self.path).mode("0644")
    }

    /// The file as it should be.
    // This is where a parameter that was left out gets its default.
    fn text(&self) -> String {
        format!("{}\n", self.greeting.as_deref().unwrap_or("hello"))
    }
}

// What Caravel calls. Each of these runs in a new process, so nothing is kept from one to the next.
impl Resource for Login {
    type Handle = Handle;

    /// What it is called in the output and in reports, after `web.Login`. Never put a secret in it.
    // Use what tells one declaration from another, which here is the path.
    fn name(&self) -> String {
        self.path.display().to_string()
    }

    /// The files that it writes, so that Caravel can refuse a `purge` that would delete one of them.
    // Remove this if it writes none. With `ensure = "absent"`, return `vec![]`.
    fn writes(&self) -> Vec<PathBuf> {
        vec![self.path.clone()]
    }

    /// Refuse parameters that cannot be right, with `bail!("...")`.
    // Also runs with `caravel lint`, on other machines, so do not look at the system here.
    fn validate(&self) -> Result<()> {
        self.file().check_parameters()
    }

    /// Find what differs from the declaration, and change nothing. An empty list means that all is well.
    // With `--check`, Caravel stops after this. `ctx` says how this run goes, such as whether to show
    // diffs, and `File` takes care of that. For anything else, return `Change::new("name", old, new)`.
    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        self.file().check(ctx, self.text())
    }

    /// Make it as declared. Only runs if `check` found something.
    fn apply(&self, ctx: &Context) -> Result<()> {
        self.file().write(ctx, self.text())
    }

    /// The properties as they are now. Called when the code asks for one.
    fn state(&self) -> Result<Handle> {
        let text = self.file().read()?;
        Ok(Handle {
            length: text.map(|t| t.len()),
        })
    }
}
````
<!-- END GENERATED -->

### A resource that runs a program

The example above manages a file. This one has a program compare and change the system. It is `caravel.clock.Zone`:

**`modules/clock/src/zone.rs`**

```rust
use caravel_devkit::prelude::*;

/// The time zone of the system.
///
/// Needs systemd. Services that are running keep the old time zone until they are restarted.
///
/// ```lua
/// caravel.clock.Zone{
///   name = "Europe/Lisbon",
/// }
/// ```
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    /// Name of the time zone, as in `timedatectl list-timezones`.
    name: String,
}

/// What a declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct Handle {
    /// The time zone that is set now.
    current: String,
}

/// The time zone that is set. `check` and `state` both need it.
fn current() -> Result<String> {
    let mut show = clean_command("timedatectl");
    show.args(["show", "--property=Timezone", "--value"]);
    let output = command::run_ok(&mut show, command::MINUTES)?;
    Ok(output.stdout.trim().to_string())
}

impl Zone {
    /// What has to change, given the zone that is set now. It needs no system, so it is easy to test.
    fn changes(&self, current: &str) -> Vec<Change> {
        if current == self.name {
            return vec![];
        }
        vec![Change::new("zone", current, self.name.as_str())]
    }
}

impl Resource for Zone {
    type Handle = Handle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        let allowed = |c: char| c.is_ascii_alphanumeric() || "/_+-".contains(c);
        let name = &self.name;
        if !name.starts_with(|c: char| c.is_ascii_alphabetic()) || !name.chars().all(allowed) {
            bail!("name must be a time zone such as \"Europe/Lisbon\", not {name:?}");
        }
        Ok(())
    }

    fn check(&self, _ctx: &Context) -> Result<Vec<Change>> {
        Ok(self.changes(&current()?))
    }

    fn apply(&self, _ctx: &Context) -> Result<()> {
        // `--` ends the options, so that no value can be taken for one.
        let mut set = clean_command("timedatectl");
        set.args(["set-timezone", "--", &self.name]);
        command::run_ok(&mut set, command::MINUTES)?;
        Ok(())
    }

    fn state(&self) -> Result<Handle> {
        Ok(Handle {
            current: current()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_only_another_zone() {
        let zone = Zone::declare(json!({ "name": "Europe/Lisbon" })).unwrap();
        assert!(zone.changes("Europe/Lisbon").is_empty());
        assert_eq!(zone.changes("Etc/UTC")[0].new, "Europe/Lisbon");
    }

    #[test]
    fn refuses_what_is_no_zone() {
        assert!(Zone::declare(json!({ "name": "--help" })).is_err());
        assert!(Zone::declare(json!({ "name": "Europe/Lisbon", "zone": 1 })).is_err());
    }
}
```

### How Caravel runs it

`validate`, then `name`, `keys` and `writes`, then `check`, then `apply` if `check` found something and this is no run with `--check`, then `state`.
`caravel validate` stops after `writes`.

- Each of these runs in a new process, with `/` as its working directory, a fixed `PATH`, and no variables of the shell. Nothing is
  kept in memory from `check` to `apply`: look again.
- `check` and `apply` must agree about what is right. Let both use the same function, as `text` above, or `edited(&self, text: &str) ->
  Result<String>` for a part of a file, which returns the text unchanged if it is right already.
- `state` must work whether or not the thing exists, as it also runs after a `--check`. Use an `Option` for what may be missing.
- For something that must exist, such as a program from a package, use `ctx.need(...)`. With `--check`, it gives `None` if an earlier
  resource would have made it. Then return a `Change`, as it would change.
- An error is for people: say what is wrong and with which value, as in `bail!("port must not be 22, which is for SSH")`.
- Declaring the same thing twice in a manifest is allowed. `keys` is what must differ within one declaration, such as a list of names.
- A resource that creates or changes files returns their absolute paths in `writes`, and `vec![]` with `ensure = "absent"`. Then a `File`
  with `purge = true` that would delete one is an error, in `caravel validate` and before the first change of a run. Without `writes`, the purge
  deletes the file in every run and nobody is told.

A method is a field of the type `Action` in `Handle`, given as `Action` in `state`. `apply_action` carries it out, and `check_action` says
whether there is something to do. Manifests can call it, or give it to `on_change`.

### What the devkit has

`use caravel_devkit::prelude::*;` brings all of this, taken from its source, and also `PathBuf`, `ExitCode`, `Result`, `bail!`, the trait for
`.context("...")`, `json!`, `Value`, `Serialize`, `Deserialize` and `JsonSchema`.

<!-- BEGIN GENERATED: api -->
````rust
// resource.rs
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

// impl Context

/// Whether something missing now might exist by the time a real run got here. A
/// resource reports "would change" instead of failing only when this is true.
pub fn may_be_supplied(&self) -> bool;

/// What something needs, or `None` if it is missing now but may be supplied.
pub fn need<T>(&self, found: Result<T>) -> Result<Option<T>>;

/// Have Caravel print a warning, for something that is probably wrong but may be meant. A
/// decrypted secret in it is hidden, but a `sensitive` declaration does not hide the warning, so
/// leave out what that is about.
pub fn warn(&self, text: impl Into<String>);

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

// impl Change

/// `property` went from `old` to `new`. Both are printed and end up in reports.
pub fn new(
    property: impl Into<Cow<'static, str>>,
    old: impl Into<Value>,
    new: impl Into<Value>,
) -> Self;

/// Say which of several things in one declaration this is about.
pub fn of(mut self, item: &str) -> Self;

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

// impl Sensitive

pub fn is_on(self) -> bool;

/// `text`, or `(sensitive)` if this is on. For what your own messages and changes say.
pub fn hide(self, text: impl Display) -> String;

/// A parameter with the path of a file in the project that uses the module. A relative one starts
/// at the base of that project, and is absolute by the time you see it. An address such as
/// `https://...` is left as it is.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Default, Clone, PartialEq)]
#[serde(transparent)]
#[schemars(extend("x-luau" = "Path", "x-type" = "path"))]
pub struct ProjectPath(PathBuf);

// file.rs
/// A file, by its path and what its permissions should be.
///
/// ```no_run
/// # use caravel_devkit::prelude::*;
/// # fn example(ctx: &Context) -> Result<()> {
/// let file = File::at("/etc/motd").mode("0644");
/// let text = file.read()?.unwrap_or_default();
/// let new = text + "ahoy\n";
/// if !file.check(ctx, &new)?.is_empty() {
///     file.write(ctx, &new)?;
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct File {
    path: PathBuf,
    owner: Option<String>,
    group: Option<String>,
    mode: Option<String>,
    validate: Option<String>,
}

// impl File

/// The file at an absolute path.
pub fn at(path: impl AsRef<Path>) -> Self;

/// Name of the user it should belong to. Left alone if `None`, as with the group and mode.
pub fn owner<'a>(mut self, owner: impl Into<Option<&'a str>>) -> Self;

/// Name of the group it should belong to.
pub fn group<'a>(mut self, group: impl Into<Option<&'a str>>) -> Self;

/// Its mode in octal, such as `"0640"`. A new file without one gets `0644`, with a
/// warning if the declaration holds a decrypted secret.
pub fn mode<'a>(mut self, mode: impl Into<Option<&'a str>>) -> Self;

/// A shell command that must succeed before new content is put in place, such as
/// `"visudo -cf %s"`. `%s` is the file to check.
pub fn validate<'a>(mut self, command: impl Into<Option<&'a str>>) -> Self;

/// Reject a path, mode or command that cannot be right. For [`crate::Resource::validate`].
pub fn check_parameters(&self) -> Result<()>;

/// Its text, or `None` if there is no file. Something else there is an error, such as a
/// folder or a symbolic link.
pub fn read(&self) -> Result<Option<String>>;

/// The same for a file that need not be text.
pub fn read_bytes(&self) -> Result<Option<Vec<u8>>>;

/// What differs from a file with this content and these permissions. Shows a diff if someone
/// asked for that and the resource is not `sensitive`.
pub fn check(&self, ctx: &Context, content: impl AsRef<[u8]>) -> Result<Vec<Change>>;

/// What differs in its owner, group and mode.
pub fn check_permissions(&self, ctx: &Context) -> Result<Vec<Change>>;

/// Show how this content differs from what the file has now, if someone asked for diffs and
/// the resource is not `sensitive`. [`File::check`] does this too.
pub fn show_diff(&self, ctx: &Context, content: impl AsRef<[u8]>) -> Result<()>;

/// Put this content in place, with these permissions. What is not set is kept as it was,
/// extended attributes such as SELinux labels included.
pub fn write(&self, ctx: &Context, content: impl AsRef<[u8]>) -> Result<()>;

/// Delete the file, if it is there.
pub fn remove(&self) -> Result<()>;

// command.rs
// Called as command::MINUTES, command::run and so on

/// A timeout for a command that should not take long, as `Exec` has.
pub const MINUTES: Option<Duration> = Some(Duration::from_secs(300));

/// Run a command to completion with no stdin. `timeout` of `None` waits forever.
pub fn run(command: &mut Command, timeout: Option<Duration>) -> Result<Output>;

/// Like [`run`], failing if the command does. The error shows its arguments, so they must
/// not hold anything secret.
pub fn run_ok(command: &mut Command, timeout: Option<Duration>) -> Result<Output>;

/// Run a command that reads `input`, for what must not show in the list of processes. It
/// must be short enough for a pipe to hold, which is at least 4 KiB.
pub fn run_with_input(
    command: &mut Command,
    input: &str,
    timeout: Option<Duration>,
) -> Result<Output>;

pub struct Output {
    pub status: ExitStatus,
    /// The first [`CAPTURE`] bytes of each stream.
    pub stdout: String,
    pub stderr: String,
    stdout_tail: String,
    stderr_tail: String,
}

// impl Output

/// The exit code, or 128 and the number of the signal that ended it, as a shell says it.
pub fn code(&self) -> Option<i32>;

/// What happened, for an error message: the exit code, and what [`Output::explain`] gives.
pub fn failure(&self) -> String;

// common.rs
/// A program that gets a clean environment, whoever started Caravel, as `Exec` does. Run it with
/// [`crate::command::run_ok`].
pub fn clean_command(program: &str) -> Command;

/// `ensure` for a resource that is either there or not. One with more states has its own.
#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}
````
<!-- END GENERATED -->

### Security

- Read and write files with `File`, not `std::fs`. It refuses a path that another user could redirect with a link, and replaces the file
  in one step.
- Run programs with `clean_command` and `command::run_ok`, not `std::process::Command`. Give each argument by itself. Never build a
  command for `sh -c` from parameters. Refuse values that begin with `-`, or put `--` before them.
- A resource that can hold a password or token needs a `sensitive: Sensitive` field with `#[serde(default)]`. Without it, Caravel refuses to
  give it a decrypted secret. Use `self.sensitive.hide(...)` in your own messages, and in a `Change`. If nothing reads the field, write
  `#[allow(dead_code)]` above it.
- Never put a secret in `name`, a property, a warning or the arguments of a program, as every user can see those. Give it to a program
  with `command::run_with_input`, or in a file with the mode `0600`.
- A file that holds a secret needs a mode. Give the resource a parameter for it, or say in the documentation to declare the file with
  `caravel.core.File` first. `File` keeps an owner, group and mode that you do not set.
- Check a download against a hash that the user gives.
- No `unwrap`, `expect` or `panic!` outside of tests. Return an error.

## Step 3: Build it (Rust only)

```sh
caravel module build web
```

Run it after each change of the code, or every command that uses the module says that the code changed after it was built. It compiles
the program, and writes `artifacts/description.json` and a page for each resource in `docs/`. It must print no warning: one says
what has no comment or no example.

## Step 4: Test it

1. In Rust, put what decides in functions without side effects, and test those: `cargo test --manifest-path modules/web/Cargo.toml`.
   `Login::declare(json!({ ... }))` makes a declaration as a manifest does. Always have a test that the result of the first run
   needs no change in a second one.
2. Run `caravel lint`. It checks the module, runs `init.cvl` without looking at the system, and runs the examples in the comments.
   A warning that the module has no repository of its own is about step 6, and is no mistake in the code.
3. Run `caravel module test web`, if there is Docker or Podman. In a module in Rust it first runs `cargo test`, on this computer, and stops if a test
   fails. Then it applies each example twice, in a new container with systemd, and fails if the
   second run changes anything. `--image rockylinux:9` tests on another system than Debian 13. What the examples need first, such as a package,
   goes in `tests/setup.cvl` in the folder of the module. The first run takes a minute more.
4. The examples do not cover everything. On a machine that can be thrown away, such as a container with systemd, run these with a manifest that uses the resource. To try one
   declaration without a manifest, use `-e`:

   ```sh
   caravel apply . --check --diff    # shows the change, and makes none
   caravel apply .                   # makes it
   caravel apply .                   # must say 0 changed
   caravel apply -e 'caravel.clock.Zone{ name = "Atlantic/Azores" }'
   ```

5. Change by hand what the resource manages, and apply again: it must repair that, and leave everything else alone. Also try the values
   it should refuse, something missing that it needs, and `sensitive = true` if it has that.

## Step 5: Document it

`caravel module docs web` prints the documentation, and `caravel module build web` writes it to `docs/`, also for Luau. The first
paragraph of the comment is the summary that editors show first, so say in it what the resource is. What follows is shown as details, and the
comment ends with the example. Say for each parameter what it does and what happens without it. Do not list the parameters in
the text, as that happens by itself.

## Step 6: Use it in the project

A manifest in the project has it as `caravel.web.Login{ ... }`. Commit the module with the project. A module in Luau needs nothing else. The
binary of a module in Rust is not in git: it works on the machine where it was built, and hosts that get the project from git need a module
from a release, as in step 7.

## Step 7: Release it, if the user wants to share it

Nobody has to publish a module. Ask first, as this makes the code public.

1. The module gets a git repository of its own, with its files at the top, and a `Caravel.toml` that has `[module]` with its `name`. Make it with
   `caravel init caravel-web --module web --yes`, and copy the files of `modules/web` there, except `target`.
2. Commit everything that `.gitignore` allows, such as `Cargo.lock`, `docs/` and `artifacts/description.json`. The binaries are left out.
3. For Rust, run `caravel init --ci github` in it, or `--ci gitlab`. This adds a workflow that builds the binaries and publishes them.
   To build them by hand, run `caravel module build --release`, which writes them to `artifacts/release/`. It needs the targets
   `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, and fails if something that belongs in git was out of date. So run
   `caravel module build` and commit before you give the tag.
4. Commit, `git push origin main`, then `caravel module publish --tag v1.0.0`. It checks that git has all of the module, makes the tag on this commit and
   pushes it, and prints where the workflow runs. Only the tag makes a release, never a push to `main`. Do not make the tag before: if there is
   something to correct, it would be on the wrong commit. Git cannot ask for a password meanwhile. For Rust, the workflow takes some minutes after that.
5. In a project: `caravel module add https://github.com/example/caravel-web --tag v1.0.0`. `Caravel.lock` then has the commit and the SHA-256
   of each binary, and hosts refuse any other. Commit it, with `Caravel.toml`.

For a new version, commit, push and publish again, with a new tag. A version is never replaced. In the project, change the tag in `Caravel.toml` and run `caravel module update web`.

GitHub and GitLab releases must be public. For private modules, `artifacts` below `[module]` names a web server of your own, or a
caravel-server keeps the whole module, in Luau or Rust. Then step 3 is not needed, and steps 4 and 5 are:

- `caravel module publish --tag v1.0.0 --token-file FILE`, in the module, after committing. It sends the module to the server,
  and then makes the tag and pushes it, if the repository has a remote. If the push fails, the same command again does the rest. `[server]` in the
  `Caravel.toml` of the module, with `host = "caravel.example.org"`, says which server, or the option `--server caravel.example.org`. The file has an access token
  made with `caravel-server tokens add NAME --publish web`, and is outside the folder of the module. Without `--token-file`, it is `~/.config/caravel/token`. Never put a token in an argument, a variable of a command line or git. The
  server refuses other files under a tag that it has.
- `caravel module add web --tag v1.0.0`, in a project whose `Caravel.toml` has the same `[server]`. It writes `web = { server = "caravel.example.org", tag = "v1.0.0" }`.
  Hosts that have joined that server need nothing else. Other computers need an access token, whatever it is for, in `~/.config/caravel/token`.

Every host of that server can read the module, so it must not hold secrets.
The guide: https://caravel-io.github.io/caravel/guide/deploying-modules/
