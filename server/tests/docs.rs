//! The reference of the server is complete and current.

use std::fs;
use std::path::Path;

#[path = "../docs/reference.rs"]
mod reference;

#[test]
fn everything_public_is_documented() {
    assert_eq!(reference::undocumented(), Vec::<String>::new());
}

#[test]
fn generated_files_are_current() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (path, contents) in reference::generated() {
        assert!(
            fs::read_to_string(root.join(path)).is_ok_and(|c| c == contents),
            "{path} is out of date: run `cargo run --example gendocs_server`"
        );
    }
}

/// An assistant does what the skill says, so every command and setting in it must exist.
#[test]
fn the_skill_has_no_command_that_is_unknown() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../skills/caravel-server/SKILL.md");
    let text = fs::read_to_string(file).unwrap();
    let commands = caravel::docs::commands_in(&text, "caravel-server");
    for words in &commands {
        let unknown = caravel::docs::unknown_command::<caravel_server::cli::Cli>(words);
        assert_eq!(unknown, None);
    }
    // A new command is not forgotten. The service runs `run`.
    use clap::CommandFactory as _;
    for command in caravel_server::cli::Cli::command().get_subcommands() {
        let name = command.get_name();
        assert!(
            ["run", "help"].contains(&name) || commands.iter().any(|words| words[1] == name),
            "the skill does not mention {name}"
        );
    }
    let blocks: Vec<&str> = text.split("```toml\n").skip(1).collect();
    assert_eq!(blocks.len(), 1);
    let settings = blocks[0].split("```").next().unwrap();
    caravel_server::settings::Settings::parse(settings).unwrap();
}

#[test]
fn the_commands_in_the_docs_exist() {
    let unknown = caravel::docs::unknown_commands::<caravel_server::cli::Cli>("caravel-server", 75);
    assert_eq!(unknown, Vec::<String>::new());
}
