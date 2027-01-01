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

use caravel_protocol::{complain, output};
use caravel_server::cli::{self, Cli};
use clap::Parser;
use nix::sys::stat::{Mode, umask};

/// Only the owner may write.
const CLOSED: Mode = Mode::S_IWGRP.union(Mode::S_IWOTH);

fn main() -> ExitCode {
    // In a container, a shell can begin with a mask of 0, and then everybody could write to the folders made here.
    // A stricter one stays, such as that of the service.
    umask(umask(CLOSED) | CLOSED);
    match cli::run(Cli::parse()) {
        Ok(status) => status.into(),
        Err(e) => {
            complain!("{} {e:#}", output::error());
            ExitCode::FAILURE
        }
    }
}
