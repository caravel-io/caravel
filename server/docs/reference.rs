//! Generates the reference pages of the server, for `cargo run --example gendocs_server`
//! and the test of them. Not in the server, as this is all that needs Caravel itself.

use caravel::docs::{self, Page};
use clap::CommandFactory;

use caravel_server::cli::Cli;
use caravel_server::settings::{Modules, Oidc, Settings, Web};

/// Every generated file, as (path relative to the repository, contents).
pub fn generated() -> Vec<(&'static str, String)> {
    let page = Page {
        generator: "gendocs_server",
        title: "Command line of the server",
        introduction: "`caravel-server` runs on the server, and needs root. Every command exits with \
                       0 on success and 1 on failure; a mistake in the command line itself exits \
                       with 2. `--config FILE` uses that file for the \
                       [settings](server-toml.md), instead of `/etc/caravel/server.toml`.",
    };
    let settings = Page {
        generator: "gendocs_server",
        title: "Server settings",
        introduction: "",
    };
    vec![
        (
            "docs/src/reference/server-cli.md",
            docs::commands_page(&page, Cli::command()),
        ),
        (
            "docs/src/reference/server-toml.md",
            docs::keys_page::<Settings>(&settings)
                + &docs::keys_section::<Modules>("modules")
                + &docs::keys_section::<Web>("web")
                + &docs::keys_section::<Oidc>("web.oidc"),
        ),
    ]
}

/// Commands, arguments and settings without a description.
pub fn undocumented() -> Vec<String> {
    let mut missing = docs::undocumented_commands(&Cli::command(), "caravel-server");
    missing.extend(docs::undocumented_keys::<Settings>("server.toml"));
    missing.extend(docs::undocumented_keys::<Modules>("server.toml [modules]"));
    missing.extend(docs::undocumented_keys::<Web>("server.toml [web]"));
    missing.extend(docs::undocumented_keys::<Oidc>("server.toml [web.oidc]"));
    missing
}
