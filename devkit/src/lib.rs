//! Write modules for [Caravel](https://github.com/caravel-io/caravel) in Rust: resources that a
//! manifest uses like the built-in ones, as in `caravel.web.Login{ ... }`.
//!
//! A resource is a struct. Its fields are the parameters, its `///` comments the documentation, and
//! [`Resource`] says how to compare it with the system and how to change that:
//!
//! ```no_run
//! use caravel_devkit::prelude::*;
//!
//! /// A file that greets people.
//! #[derive(Deserialize, JsonSchema)]
//! #[serde(deny_unknown_fields)]
//! struct Greeting {
//!     /// Absolute path of the file.
//!     path: PathBuf,
//!     /// Who to greet. Defaults to everyone.
//!     name: Option<String>,
//! }
//!
//! impl Greeting {
//!     fn text(&self) -> String {
//!         format!("ahoy, {}\n", self.name.as_deref().unwrap_or("everyone"))
//!     }
//! }
//!
//! impl Resource for Greeting {
//!     type Handle = ();
//!
//!     fn name(&self) -> String {
//!         self.path.display().to_string()
//!     }
//!     fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
//!         File::at(&self.path).check(ctx, self.text())
//!     }
//!     fn apply(&self, ctx: &Context) -> Result<()> {
//!         File::at(&self.path).write(ctx, self.text())
//!     }
//!     fn state(&self) -> Result<()> {
//!         Ok(())
//!     }
//! }
//!
//! fn main() -> ExitCode {
//!     Module::new().resource::<Greeting>().run()
//! }
//! ```
//!
//! `caravel module build` compiles the program and writes down what its resources are. The guide,
//! <https://caravel-io.github.io/caravel/guide/modules/>, has the rest.

// Failures must be errors, not panics. Tests are free to panic.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::print_stdout,
        clippy::print_stderr
    )
)]

pub mod block;
pub mod command;
pub mod common;
pub mod file;
pub mod place;
pub mod protocol;
mod resource;
mod run;
pub mod ssh_key;
pub mod units;

/// The version of this crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use anyhow;
pub use resource::{Action, Change, Context, ProjectPath, Resource, Sensitive, schema};
pub use run::Module;

/// What a resource usually needs: `use caravel_devkit::prelude::*;`.
pub mod prelude {
    pub use std::path::PathBuf;
    pub use std::process::ExitCode;

    pub use anyhow::{Context as _, Result, bail};
    pub use schemars::JsonSchema;
    pub use serde::{Deserialize, Serialize};
    pub use serde_json::{Value, json};

    pub use crate::common::{Ensure, clean_command};
    pub use crate::file::File;
    pub use crate::{Action, Change, Context, Module, ProjectPath, Resource, Sensitive, command};
}
