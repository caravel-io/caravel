//! Caravel: configuration management with Rust resources driven by Luau manifests.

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

#[macro_use(say, complain)]
extern crate caravel_protocol;

pub use caravel_devkit::{command, place};
pub use caravel_protocol::{address, output, time};

pub mod agent;
pub mod cli;
pub mod commands;
pub mod config;
pub mod docs;
pub mod engine;
pub mod format;
pub mod history;
pub mod luau;
pub mod module;
pub mod project;
pub mod report;
pub mod reports;
pub mod resource;
pub mod schema;
pub mod secrets;
pub mod state;
pub mod template;
pub mod upgrade;
pub mod uplink;
