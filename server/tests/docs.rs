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

/// Two programs send commands. Their help differs on purpose, but not what the options are called and do.
#[test]
fn both_programs_send_commands_in_the_same_way() {
    use caravel_protocol::commands::{MOST_TIME, MOST_WAIT};
    use clap::CommandFactory as _;
    type Options = Vec<(String, Option<char>, Vec<String>, bool)>;
    let options = |program: clap::Command, name: &str, only_here: &[&str]| -> Options {
        let command = program.find_subcommand("command").unwrap();
        let command = command.find_subcommand(name).unwrap();
        for (option, most) in [("timeout", MOST_TIME), ("wait", MOST_WAIT)] {
            if let Some(arg) = command.get_arguments().find(|arg| arg.get_id() == option) {
                let help = arg.get_help().unwrap().to_string();
                assert!(
                    help.contains(&format!("at most {}d", most / 86400)),
                    "{help}"
                );
            }
        }
        let mut options: Options = (command.get_arguments())
            .filter(|arg| !only_here.contains(&arg.get_id().as_str()))
            .map(|arg| {
                let defaults = arg.get_default_values().iter();
                let defaults = defaults.map(|d| d.to_string_lossy().into()).collect();
                (
                    arg.get_id().to_string(),
                    arg.get_short(),
                    defaults,
                    arg.is_required_set(),
                )
            })
            .collect();
        options.sort();
        options
    };
    for name in ["run", "list", "show", "cancel"] {
        // Where the server is, and with which token. The server itself can list more.
        let caravel = options(
            caravel::cli::Cli::command(),
            name,
            &["server", "port", "token_file"],
        );
        let server = options(caravel_server::cli::Cli::command(), name, &["lines"]);
        assert_eq!(caravel, server, "{name}");
    }
}
