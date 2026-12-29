//! The modules that the server keeps. What this has to hold out against is in `docs/dev/SERVER_SECURITY.md`.
//!
//! The server stores files and hands them out. It never runs or unpacks any of them.

pub mod cli;
pub mod serve;
pub mod store;
pub mod sync;
