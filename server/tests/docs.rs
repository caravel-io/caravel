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
            ["run", "help"].contains(&name)
                || command.is_hide_set()
                || commands.iter().any(|words| words[1] == name),
            "the skill does not mention {name}"
        );
    }
    // The other one is about `Caravel.toml`.
    let blocks = text.split("```toml\n").skip(1);
    let blocks: Vec<&str> = blocks.filter(|b| !b.starts_with("[server]")).collect();
    assert_eq!(blocks.len(), 1);
    let settings = blocks[0].split("```").next().unwrap();
    caravel_server::settings::Settings::parse(settings).unwrap();
}

#[test]
fn the_commands_in_the_docs_exist() {
    let unknown = caravel::docs::unknown_commands::<caravel_server::cli::Cli>("caravel-server", 75);
    assert_eq!(unknown, Vec::<String>::new());
}

/// Whatever an admin can do is on a page that says what it is for, and not only in the reference.
#[test]
fn nothing_is_only_in_the_reference() {
    let missing = caravel::docs::unmentioned::<caravel_server::cli::Cli>(
        "caravel-server",
        &["server-toml.md"],
    );
    assert_eq!(missing, Vec::<String>::new());
}

#[test]
fn every_page_of_the_web_gui_has_a_section() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let code = fs::read_to_string(root.join("src/web/pages.rs")).unwrap();
    let (_, menu) = code.split_once("const SECTIONS: ").unwrap();
    let menu = menu.split("\n];").next().unwrap();
    let names: Vec<&str> = menu
        .split("Section::")
        .skip(1)
        .filter_map(|e| e.split('"').nth(1))
        .collect();
    assert!(names.len() >= 6, "{names:?}");
    let page = fs::read_to_string(root.join("../docs/src/server/web.md")).unwrap();
    for name in names {
        assert!(
            page.contains(&format!("\n## {name}\n")),
            "no section about {name}"
        );
    }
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

/// Diagrams are drawn by hand, so nothing else notices when the code goes on without them.
#[test]
fn the_diagrams_are_about_this_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    let page = read("docs/dev/DIAGRAMS.md");
    let is_part = |c: char| c.is_ascii_alphanumeric() || "/_.{}-".contains(c);
    let words: Vec<&str> = page.split(|c| !is_part(c)).collect();

    let files = words
        .iter()
        .filter(|w| w.contains('/') && w.ends_with(".rs"));
    let missing: Vec<_> = files.filter(|f| !root.join(f).exists()).collect();
    assert!(missing.is_empty(), "there is no {missing:?}");

    // The addresses, both ways. The names of the port for hosts all begin alike, but for one.
    let code = read("server/src/http.rs")
        + &read("server/src/web/mod.rs")
        + &read("server/src/web/oidc.rs");
    let texts: Vec<&str> = code.split('"').collect();
    let named = |w: &&&str| w.starts_with("/v1/") || w.starts_with("/sign-in");
    let wrong: Vec<_> = (words.iter().filter(named))
        .filter(|w| !texts.contains(w))
        .collect();
    assert!(wrong.is_empty(), "the server does not answer {wrong:?}");
    let routes = texts
        .iter()
        .filter(|t| t.starts_with("/v1/") || **t == "/install");
    let forgotten: Vec<_> = routes.filter(|r| !words.contains(r)).collect();
    assert!(forgotten.is_empty(), "no diagram has {forgotten:?}");

    let diagram = |kind: &str| {
        let (_, rest) = page.split_once(&format!("```mermaid\n{kind}\n")).unwrap();
        rest.split("```").next().unwrap()
    };
    let mut tables = vec![];
    for file in ["db.rs", "db/commands.rs", "db/modules.rs", "db/releases.rs"] {
        let code = read(&format!("server/src/{file}"));
        for rest in code.split("create table ").skip(1) {
            tables.push(rest.split(' ').next().unwrap().to_string());
        }
    }
    assert!(tables.len() > 15, "{tables:?}");
    let drawn: Vec<&str> = diagram("erDiagram").split_whitespace().collect();
    for table in &tables {
        assert!(
            drawn.contains(&table.as_str()),
            "the diagram has no {table}"
        );
    }

    let states = diagram("stateDiagram-v2");
    for state in caravel_protocol::commands::State::ALL {
        let word = serde_json::to_value(state).unwrap();
        let word = word.as_str().unwrap();
        assert!(
            states.contains(&format!(" {word}")),
            "the diagram has no {word}"
        );
    }
}
