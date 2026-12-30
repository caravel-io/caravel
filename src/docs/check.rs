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
    for c in line.trim().chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ') => words.extend(word.take()),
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
