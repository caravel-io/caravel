//! The module that `tests/e2e_rust_modules.rs` compiles.

mod note;
mod trouble;

use caravel_devkit::prelude::*;

fn main() -> ExitCode {
    Module::new()
        .resource::<note::Note>()
        .resource::<trouble::Trouble>()
        .run()
}
