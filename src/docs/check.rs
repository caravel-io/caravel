//! What tests look for in the docs: examples, and commands that exist.

use crate::project;

/// Every use of `program` in a Markdown text, split into its arguments as a shell does: in blocks for a shell, and in running text if it
/// has more than the name. What a pipe or a redirection does with it is left out.
pub fn commands_in(markdown: &str, program: &str) -> Vec<Vec<String>> {
    let mut found = vec![];
    let mut block: Option<bool> = None;
    // A command may go on in the next line.
    for line in markdown.replace("\\\n", " ").lines() {
        if let Some(language) = line.trim().strip_prefix("```") {
            block = match block {
                None => Some(["sh", "bash"].contains(&language)),
                Some(_) => None,
            };
            continue;
        }
        match block {
            Some(true) => found.extend(arguments(line, program)),
            Some(false) => {}
            None => {
                let code = line.split('`').skip(1).step_by(2);
                found.extend(code.filter_map(|code| arguments(code, program)));
            }
        }
    }
    found.retain(|words| words.len() > 1);
    found
}

/// The words of a command, if the first one, or that after `sudo`, is `program`.
fn arguments(line: &str, program: &str) -> Option<Vec<String>> {
    let mut words = vec![];
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut rest = line.trim().chars();
    while let Some(c) = rest.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ') => words.extend(word.take()),
            (None, '<') if let Some(name) = placeholder(rest.as_str()) => {
                *word.get_or_insert_default() += &format!("<{name}>");
                rest = rest.as_str()[name.len() + 1..].chars();
            }
            (None, '|' | '<' | '>' | ';' | '&') => {
                // As in `2>/dev/null`.
                word.take_if(|w| c == '>' && w.bytes().all(|b| b.is_ascii_digit()));
                break;
            }
            (None, '#') if word.is_none() => break,
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    if words.first().is_some_and(|w| w == "sudo") {
        words.remove(0);
    }
    (words.first()? == program).then_some(words)
}

/// The name in `<public key>`, which a reader fills in, if that is what begins here after the `<`, and not a redirection.
fn placeholder(rest: &str) -> Option<&str> {
    let (name, _) = rest.split_once('>')?;
    let is_name = name.starts_with(char::is_alphabetic) && !name.ends_with(' ');
    is_name.then_some(name)
}

/// The commands of `program` in the docs and the README that its command line `C` does not know. At least `least` are found, or the
/// search is wrong.
pub fn unknown_commands<C: clap::Parser>(program: &str, least: usize) -> Vec<String> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let pages = project::files_below(&root.join("docs/src")).unwrap_or_default();
    let mut unknown = vec![];
    let mut found = 0;
    for page in pages.into_iter().chain([root.join("README.md")]) {
        let text = std::fs::read_to_string(&page).unwrap_or_default();
        for words in commands_in(&text, program) {
            found += 1;
            let error = unknown_command::<C>(&words);
            unknown.extend(error.map(|error| format!("{}: {error}", page.display())));
        }
    }
    if found < least {
        unknown.push(format!("only {found} commands found"));
    }
    unknown
}

/// Why the command line `C` does not know a command that a text shows. Running text may leave out what a command needs.
pub fn unknown_command<C: clap::Parser>(words: &[String]) -> Option<String> {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    let error = C::try_parse_from(words).err()?;
    let left_out = match error.kind() {
        ErrorKind::MissingRequiredArgument
        | ErrorKind::MissingSubcommand
        | ErrorKind::DisplayHelp
        | ErrorKind::DisplayVersion
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => true,
        ErrorKind::InvalidValue => {
            matches!(error.get(ContextKind::InvalidValue), Some(ContextValue::String(v)) if v.is_empty())
        }
        _ => false,
    };
    (!left_out).then(|| format!("{words:?}: {error}"))
}

/// What a user can do and no page of the guide or about the server says: commands of `C`, their options, and the keys of these reference pages.
/// The tutorials do not count, as nobody looks things up there, and neither does the reference.
pub fn unmentioned<C: clap::CommandFactory>(program: &str, settings: &[&str]) -> Vec<String> {
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/src");
    let mut pages = String::new();
    for page in ["guide", "server"].map(|d| project::files_below(&docs.join(d)).unwrap_or_default())
    {
        for page in page {
            let name = page
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !name.starts_with("tutorial") && name != "caravel-guide.md" {
                pages += &std::fs::read_to_string(&page).unwrap_or_default();
                pages += "\n";
            }
        }
    }
    let shown = commands_in(&pages, program);
    let mut missing = vec![];
    let mut waiting = vec![(vec![], C::command())];
    while let Some((path, command)) = waiting.pop() {
        let name = [&[program.to_string()], &path[..]].concat();
        if !shown.iter().any(|words| words.starts_with(&name)) {
            missing.push(name.join(" "));
        }
        let options = command.get_arguments().filter(|a| !a.is_hide_set());
        for option in options.filter_map(|a| a.get_long()) {
            if !["help", "version"].contains(&option) && !has_word(&pages, &format!("--{option}")) {
                missing.push(format!("{} --{option}", name.join(" ")));
            }
        }
        for inner in command
            .get_subcommands()
            .filter(|c| !c.is_hide_set() && c.get_name() != "help")
        {
            let path = [&path[..], &[inner.get_name().to_string()]].concat();
            waiting.push((path, inner.clone()));
        }
    }
    for page in settings {
        let text = std::fs::read_to_string(docs.join("reference").join(page)).unwrap_or_default();
        let keys = text
            .lines()
            .filter_map(|l| l.strip_prefix("| `")?.split_once("` |"));
        let before = missing.len();
        let mut count = 0;
        for (key, _) in keys {
            count += 1;
            // As code: `key`, `section.key`, or a line of a file.
            let is_there = ["`", ".", "\n", "[", ", "].iter().any(|start| {
                ["`", " =", " ", "]"]
                    .iter()
                    .any(|end| pages.contains(&format!("{start}{key}{end}")))
            });
            if !is_there {
                missing.push(format!("{key} in {page}"));
            }
        }
        if count == 0 {
            missing.truncate(before);
            missing.push(format!("{page} has no settings"));
        }
    }
    missing.sort();
    missing
}

/// Whether the text has this option, and not only one that begins with it.
fn has_word(text: &str, option: &str) -> bool {
    text.match_indices(option).any(|(at, _)| {
        let next = text[at + option.len()..].chars().next();
        !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}
