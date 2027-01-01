//! `caravel-server`: lets hosts join, and keeps their reports.
//!
//! Whatever comes from a host may be hostile, also from one that has joined. What that means for
//! each part is in `docs/dev/SERVER_SECURITY.md`.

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

pub mod accounts;
pub mod backup;
pub mod ca;
pub mod cli;
pub mod commands;
pub mod db;
pub mod http;
pub mod installing;
pub mod joining;
pub mod limits;
pub mod modules;
pub mod online;
pub mod packages;
pub mod releases;
pub mod reports;
pub mod rights;
pub mod settings;
pub mod setup;
pub mod text;
pub mod tokens;
pub mod upgrade_hosts;
pub mod upgrade_self;
pub mod web;
