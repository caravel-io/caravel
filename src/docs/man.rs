//! Pages for `man`, from the same texts as `--help` and the reference.

use super::book::{about, arguments, commands_of, default_of};
use super::{BOOK, extras_page, markdown, resources};
use crate::resource::Kind;

/// A page: its name, such as `caravel-apply`, and the section of the manual.
pub struct ManPage {
    pub name: String,
    pub section: u8,
    text: String,
}

impl ManPage {
    /// The page as `man` reads it. A paragraph needs no mark right after a title.
    pub fn roff(&self) -> String {
        let lines: Vec<&str> = self.text.lines().collect();
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate() {
            let above = i.checked_sub(1).and_then(|i| lines.get(i));
            let is_title = above.is_some_and(|l| l.starts_with(".SH ") || l.starts_with(".SS "));
            if *line != ".PP" || !is_title {
                out += &format!("{line}\n");
            }
        }
        out
    }

    /// Below the folder `man`, such as `man1/caravel-apply.1`.
    pub fn file(&self) -> String {
        format!("man{0}/{1}.{0}", self.section, self.name)
    }

    fn new(name: String, section: u8, summary: &str) -> Self {
        let version = env!("CARGO_PKG_VERSION");
        let summary = inline(summary.trim_end_matches('.'));
        let text = format!(
            ".\\\" Generated from the source code of Caravel. Do not edit.\n\
             .TH \"{}\" {section} \"\" \"caravel {version}\" \"Caravel\"\n\
             .nh\n.ad l\n\
             .SH NAME\n{} \\- {summary}\n",
            escape(&name),
            escape(&name),
        );
        Self {
            name,
            section,
            text,
        }
    }

    fn part(&mut self, title: &str, text: &str) {
        self.text += &format!(".SH {}\n{text}", inline(title).to_uppercase());
    }
}

/// A page for each command of a program, and one for the program.
pub fn man_of_commands(mut root: clap::Command, section: u8) -> Vec<ManPage> {
    root.build();
    let name = root.get_name().to_string();
    let mut pages = vec![];
    add(&root, &[&name], section, &mut pages);
    pages
}

fn add(command: &clap::Command, path: &[&str], section: u8, pages: &mut Vec<ManPage>) {
    let mut page = ManPage::new(path.join("-"), section, &about(command));
    let usage = command.clone().render_usage().to_string();
    page.part("Synopsis", &verbatim(usage.trim_start_matches("Usage: ")));
    if let Some(long) = command.get_long_about() {
        page.part("Description", &help(&long.to_string()));
    }

    let mut options = String::new();
    for arg in arguments(command, path.len() == 1) {
        let long = arg.get_long().map(|long| format!("--{long}"));
        let short = arg.get_short().map(|short| format!("-{short}"));
        let flags: Vec<String> = short.into_iter().chain(long).map(|f| bold(&f)).collect();
        let values: Vec<_> = match arg.get_action().takes_values() {
            true => arg.get_possible_values(),
            false => vec![],
        };
        let values: Vec<&str> = values.iter().map(|v| v.get_name()).collect();
        let value = match arg.get_value_names() {
            _ if !values.is_empty() => bold(&values.join("|")),
            Some(names) if arg.get_action().takes_values() => {
                let names = names.iter().map(|name| format!("\\fI{}\\fR", escape(name)));
                names.collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        };
        let tag = format!("{} {value}", flags.join(", "));
        let text = arg.get_help().map(ToString::to_string).unwrap_or_default();
        let default = match default_of(arg) {
            Some(default) => format!(" The default is {}.", bold(&default)),
            None => String::new(),
        };
        let end = if text.ends_with(['.', '?', '!']) {
            ""
        } else {
            "."
        };
        options += &format!(".TP\n{}\n{}{end}{default}\n", tag.trim(), inline(&text));
    }
    if !options.is_empty() {
        page.part("Options", &options);
    }

    let below = commands_of(command);
    let mut list = String::new();
    for sub in &below {
        let name = format!("{}-{}", path.join("-"), sub.get_name());
        list += &format!(
            ".TP\n{}({section})\n{}.\n",
            bold(&name),
            inline(&about(sub))
        );
    }
    if !list.is_empty() {
        page.part("Commands", &list);
    }
    let others = match path {
        [name] if section == 1 => format!(
            "Each resource has a page too, such as {}(7).\n.br\n",
            bold(&format!("{name}-File"))
        ),
        [_] => String::new(),
        [above @ .., _] => format!("{}({section})\n.br\n", bold(&above.join("-"))),
        [] => String::new(),
    };
    page.part("See also", &format!("{others}{}\n", escape(BOOK)));
    pages.push(page);
    for sub in below {
        add(sub, &[path, &[sub.get_name()]].concat(), section, pages);
    }
}

/// A page for each resource that comes with Caravel.
pub fn man_of_resources() -> anyhow::Result<Vec<ManPage>> {
    let mut pages = vec![];
    for kind in resources() {
        let place = format!("reference/{}", kind.name.to_lowercase());
        pages.push(resource(
            &kind,
            &format!("caravel.core.{}", kind.name),
            &place,
        ));
    }
    #[cfg(feature = "extras")]
    for kind in crate::module::Module::extras()?.kinds() {
        pages.push(resource(
            kind,
            &format!("caravel.{}", kind.name),
            &extras_page(kind),
        ));
    }
    Ok(pages)
}

fn resource(kind: &Kind, called: &str, place: &str) -> ManPage {
    let name = called.rsplit('.').next().unwrap_or(called);
    let page = markdown(kind, name, 1);
    let page = page
        .split_once('\n')
        .map_or("", |(_, rest)| rest)
        .trim_start();
    let summary = page
        .split("\n\n")
        .next()
        .unwrap_or_default()
        .replace('\n', " ");
    let summary = summary.split(". ").next().unwrap_or_default();
    let mut out = ManPage::new(format!("caravel-{name}"), 7, summary);
    out.part("Synopsis", &verbatim(&format!("{called}{{ ... }}")));
    out.text += ".SH DESCRIPTION\n";
    out.text += &roff(page);
    out.part(
        "See also",
        &format!(
            "{}(1)\n.br\n{}\n",
            bold("caravel"),
            escape(&format!("{BOOK}{place}/"))
        ),
    );
    out
}

/// The text of `--help`: paragraphs, titles in capitals, and whatever is indented, which stays as it is.
fn help(text: &str) -> String {
    let mut out = String::new();
    for block in text.split("\n\n") {
        let is_title = !block.contains('\n')
            && block.contains(|c: char| c.is_ascii_uppercase())
            && !block.contains(|c: char| c.is_ascii_lowercase());
        out += &if is_title {
            format!(".SS {}\n", inline(block))
        } else if block.lines().any(|line| line.starts_with(' ')) {
            verbatim(block)
        } else {
            format!(".PP\n{}\n", inline(&block.replace('\n', " ")))
        };
    }
    out
}

/// The Markdown that the reference uses: headings, paragraphs, lists, blocks of code, and tables whose first column is a name.
fn roff(markdown: &str) -> String {
    let mut out = String::new();
    let mut lines = markdown.lines().peekable();
    let begins = |line: &str| {
        line.is_empty()
            || ["#", "|", "- ", "```"]
                .iter()
                .any(|start| line.starts_with(start))
    };
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        if line.starts_with("```") {
            let code: Vec<&str> = lines.by_ref().take_while(|line| *line != "```").collect();
            out += &verbatim(&code.join("\n"));
        } else if line.starts_with('#') {
            let title = line.trim_start_matches('#').trim();
            out += &format!(".SH {}\n", inline(title).to_uppercase());
        } else if line.starts_with('|') {
            let cells = line.trim_matches('|').replace("\\|", "\0");
            let cells: Vec<String> = cells
                .split('|')
                .map(|cell| cell.trim().replace('\0', "|"))
                .collect();
            // Not the head of the table, nor the line below it.
            if let [name, rest @ ..] = cells.as_slice()
                && name.starts_with('`')
            {
                let (text, kind) = rest.split_last().map_or(("", ""), |(text, kind)| {
                    (text.as_str(), kind.first().map_or("", String::as_str))
                });
                let kind = match kind {
                    "" => String::new(),
                    kind => format!(" ({})", inline(kind)),
                };
                out += &format!(".TP\n{}{kind}\n{}\n", inline(name), inline(text));
            }
        } else {
            let (start, first) = match line.strip_prefix("- ") {
                Some(item) => (".IP \\(bu 2\n", item),
                None => (".PP\n", line),
            };
            let mut text = first.to_string();
            while let Some(line) = lines.next_if(|line| !begins(line)) {
                text += &format!(" {}", line.trim_start());
            }
            out += &format!("{start}{}\n", inline(&text));
        }
    }
    out
}

/// Text that stays as it is, line by line.
fn verbatim(text: &str) -> String {
    let lines = text.lines().map(|line| format!("{}\n", escape(line)));
    format!(".PP\n.RS 4\n.nf\n{}.fi\n.RE\n", lines.collect::<String>())
}

/// A line of prose, with code and bold text in bold, and links as their text. An address elsewhere follows it.
fn inline(text: &str) -> String {
    let mut out = String::new();
    // Every second part is code.
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            out += &bold(part);
            continue;
        }
        for (i, part) in part.split("**").enumerate() {
            out += &if i % 2 == 1 { bold(part) } else { escape(part) };
        }
    }
    without_links(&out)
}

/// The text is escaped already, which leaves brackets as they are.
fn without_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, address, after)) = rest.split_once("](").and_then(|(before, after)| {
        let (address, after) = after.split_once(')')?;
        Some((before, address, after))
    }) {
        match before.rfind('[').and_then(|at| before.split_at_checked(at)) {
            Some((start, link)) => out += &format!("{start}{}", link.trim_start_matches('[')),
            None => out += before,
        }
        if address.starts_with("https:") {
            out += &format!(" ({address})");
        }
        rest = after;
    }
    out + rest
}

fn bold(text: &str) -> String {
    format!("\\fB{}\\fR", escape(text))
}

/// Characters that groff would take for something else, or print as others, so that nobody could copy a command.
fn escape(text: &str) -> String {
    let mut out = String::new();
    // A line that starts with one of these is a request to groff.
    if text.starts_with(['.', '\'']) {
        out += "\\&";
    }
    for c in text.chars() {
        match c {
            '\\' => out += "\\e",
            '-' => out += "\\-",
            '\'' => out += "\\(aq",
            '`' => out += "\\(ga",
            '^' => out += "\\(ha",
            '~' => out += "\\(ti",
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_roff() {
        let text = "Takes `a-b` or\n**not**, see [the *guide*](../x.md) and [that](https://x.io/a-b).\n\n- one\n  more\n- two\n\n\
                    ## Some parts\n\n| Name | Type | Description |\n|---|---|---|\n| `x` | \"a\" \\| \"b\" | It's. |\n\n```lua\n.a\\b\n```\n";
        let expected = ".PP\nTakes \\fBa\\-b\\fR or \\fBnot\\fR, see the *guide* and that (https://x.io/a\\-b).\n\
                        .IP \\(bu 2\none more\n.IP \\(bu 2\ntwo\n.SH SOME PARTS\n\
                        .TP\n\\fBx\\fR (\"a\" | \"b\")\nIt\\(aqs.\n.PP\n.RS 4\n.nf\n\\&.a\\eb\n.fi\n.RE\n";
        assert_eq!(roff(text), expected);
    }

    #[test]
    fn help_keeps_what_is_indented() {
        let text = "Show it,\nall of it.\n\nCUSTOM FACTS\n\n    a: 1\n      b: 2";
        let expected = ".PP\nShow it, all of it.\n.SS CUSTOM FACTS\n.PP\n.RS 4\n.nf\n    a: 1\n      b: 2\n.fi\n.RE\n";
        assert_eq!(help(text), expected);
    }
}
