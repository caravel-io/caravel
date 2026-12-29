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

use std::process::ExitCode;

use caravel::cli::{self, Cli};
#[cfg(feature = "extras")]
use caravel::module::program::EXTRAS_PROGRAM;
use caravel::output;
use clap::{ColorChoice, CommandFactory, FromArgMatches};

fn main() -> ExitCode {
    // The resources in Rust of `caravel.extras` run in a process of their own, as those of any module.
    #[cfg(feature = "extras")]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == EXTRAS_PROGRAM)
    {
        return caravel_extras::module().run();
    }
    // Before parsing, so that it also counts for the help and for errors in the arguments.
    let plain = std::env::args_os().any(|a| a == "--no-color");
    let command = Cli::command().color(match plain {
        true => ColorChoice::Never,
        false => ColorChoice::Auto,
    });
    if plain {
        output::no_color();
    }
    let parsed = Cli::from_arg_matches(&command.get_matches()).unwrap_or_else(|e| e.exit());
    match cli::run(parsed) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            output::to_stderr(format_args!("{} {e:#}", output::error()));
            ExitCode::FAILURE
        }
    }
}
