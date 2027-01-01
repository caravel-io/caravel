//! What Caravel and `caravel-server` share: what they say to each other, the form of what they exchange, and how both print.
//!
//! It is internal, and changes with these two. The server depends on this and on `caravel-devkit`, and not on Caravel itself with its Lua
//! engine. Anything that comes from the other side is not to be trusted: see `docs/dev/SERVER_SECURITY.md`.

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

#[macro_use]
pub mod output;

pub mod address;
pub mod commands;
pub mod download;
pub mod follow;
pub mod keys;
pub mod messages;
pub mod module;
pub mod package;
pub mod release;
pub mod replace;
pub mod report;
pub mod signed;
pub mod time;
