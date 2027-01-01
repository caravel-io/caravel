//! The documentation is complete, current, and its examples are accepted.

use std::fs;
use std::path::{Path, PathBuf};

use caravel::docs;
use caravel::engine::{self, Options, Purpose};

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(root().join(path)).unwrap()
}

#[test]
fn everything_public_is_documented() {
    assert_eq!(docs::undocumented(), Vec::<String>::new());
}

#[test]
fn generated_files_are_current() {
    let mut files = docs::generated(&read("skills/caravel/SKILL.md")).unwrap();
    let devkit = |file: &str| Ok(read(Path::new("devkit/src").join(file)));
    let skill = docs::module_skill(&read(docs::MODULE_SKILL), devkit).unwrap();
    files.push((docs::MODULE_SKILL.into(), skill));
    for (path, contents) in files {
        assert!(
            fs::read_to_string(root().join(&path)).is_ok_and(|c| c == contents),
            "{path} is out of date: run `cargo run --example gendocs`"
        );
    }
}

fn files_ending_in(ending: &str, dir: PathBuf, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_ending_in(ending, path, found);
        } else if path.extension().is_some_and(|e| e == ending) {
            found.push(path);
        }
    }
}

fn markdown_files(dir: PathBuf, found: &mut Vec<PathBuf>) {
    files_ending_in("md", dir, found);
}

/// Without this, the website has a page that nobody finds.
/// People copy these commands, and the release has no file of another version.
#[test]
fn packages_in_the_docs_are_of_this_version() {
    let mut pages = vec![root().join("README.md")];
    markdown_files(root().join("docs/src"), &mut pages);
    markdown_files(root().join("skills"), &mut pages);
    let mut found = 0;
    for page in pages {
        let text = read(&page);
        for start in ["caravel_", "caravel-", "caravel-server_", "caravel-server-"] {
            for (at, _) in text.match_indices(start) {
                let rest = &text[at + start.len()..];
                let version: String = (rest.chars())
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                if version.is_empty() || !rest[version.len()..].starts_with("-1") {
                    continue;
                }
                found += 1;
                let current = env!("CARGO_PKG_VERSION");
                assert_eq!(version, current, "in {}: {start}{version}", page.display());
            }
        }
    }
    assert!(found >= 8, "only {found} packages found");
}

/// `caravel init` writes the version that it is, and the tutorials show what it wrote.
#[test]
fn projects_in_the_tutorials_need_this_version() {
    let mut pages = vec![];
    markdown_files(root().join("docs/src"), &mut pages);
    let current = env!("CARGO_PKG_VERSION");
    let (minor, _) = current.rsplit_once('.').unwrap();
    let mut found = 0;
    for page in pages {
        let name = page.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("tutorial-") {
            continue;
        }
        for line in read(&page)
            .lines()
            .filter(|l| l.starts_with("caravel = \""))
        {
            found += 1;
            assert_eq!(line, format!("caravel = \">={minor}\""), "in {name}");
        }
    }
    assert!(found >= 2, "only {found} found");
}

/// The pages about how Caravel works show its own code. A block begins with the name of the file, and may leave lines out, but
/// each line that it has must still be there, in this order.
#[test]
fn code_of_caravel_in_the_docs_is_real() {
    let mut pages = vec![];
    markdown_files(root().join("docs/src"), &mut pages);
    let mut found = 0;
    for page in pages {
        let text = read(&page);
        for block in text.split("```rust\n// ").skip(1) {
            let block = block.split("```").next().unwrap();
            let (file, code) = block.split_once('\n').unwrap();
            if !root().join(file).is_file() {
                continue;
            }
            found += 1;
            let source = read(file);
            let mut rest = source.lines().map(str::trim);
            for line in code.lines().map(str::trim).filter(|l| !l.is_empty()) {
                assert!(
                    rest.any(|l| l == line),
                    "{} shows a line that is not in {file} any more, or in another order: {line}",
                    page.display()
                );
            }
        }
    }
    assert!(found >= 7, "only {found} found");
}

/// The people in examples are `blackbeard`, `mary`, `francis` and `calico`, in this order. These were the names before.
#[test]
fn the_examples_have_the_right_people() {
    let mut files = vec![root().join("README.md")];
    markdown_files(root().join("docs/src"), &mut files);
    markdown_files(root().join("skills"), &mut files);
    files_ending_in(".cvl", root().join("samples"), &mut files);
    assert!(files.len() > 50);
    for file in files {
        let text = read(&file).to_lowercase();
        let mut words = text.split(|c: char| !c.is_alphanumeric());
        let old = words.find(|word| ["anne", "jack", "grace"].contains(word));
        assert_eq!(old, None, "{}", file.display());
    }
}

#[test]
fn every_page_is_in_the_summary_once() {
    let pages = root().join("docs/src");
    let summary = read("docs/src/SUMMARY.md");
    let mut files = vec![];
    markdown_files(pages.clone(), &mut files);
    for file in files {
        let page = file.strip_prefix(&pages).unwrap().display().to_string();
        let count = summary.matches(&format!("]({page})")).count();
        assert_eq!(count, usize::from(page != "SUMMARY.md"), "{page}");
    }
}

/// Hovering a resource in an editor shows the comment above it in the definitions.
#[test]
fn every_resource_has_hover_docs_with_an_example() {
    let types = read("types/caravel.d.luau");
    for resource in docs::resources() {
        let entry = format!("        {}: ((params:", resource.name);
        let (before, _) = types.split_once(&entry).expect(&resource.name);
        // The comment block immediately above the entry.
        let comment: Vec<&str> = before
            .lines()
            .rev()
            .take_while(|l| l.trim_start().starts_with("---"))
            .collect();
        assert!(
            comment.iter().any(|l| l.contains("```lua")),
            "{} has no example in its hover docs",
            resource.name
        );
        // Every resource has the same sections, in this order.
        let sections: Vec<&str> = comment
            .iter()
            .rev()
            .filter_map(|l| l.trim().strip_prefix("--- ### "))
            .collect();
        assert!(
            sections == ["Parameters", "Examples", "Details"]
                || sections == ["Parameters", "Examples"],
            "{}: {sections:?}",
            resource.name
        );
        // The first line links to its page, which exists.
        let page = format!("reference/{}", resource.name.to_lowercase());
        let link = format!("--- [Documentation]({}{page}/)", docs::BOOK);
        assert_eq!(comment.last().unwrap().trim(), link);
        assert!(
            root().join(format!("docs/src/{page}.md")).exists(),
            "{page}"
        );
    }
}

/// Parameters are parsed and validated; nothing looks at or changes this machine.
fn accept(name: &str, code: &str) -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("example.cvl");
    fs::write(&manifest, code).unwrap();
    // A template is read, unlike a source, and the page of `File` has an example with one.
    fs::create_dir(dir.path().join("templates")).unwrap();
    fs::write(dir.path().join("templates/myhost.conf.tmpl"), "").unwrap();
    let options = Options {
        purpose: Purpose::Example,
        ..Options::default()
    };
    caravel::output::silence();
    let report = engine::apply(&manifest, options).unwrap();
    match report.error {
        Some(error) => Err(format!("{name}: {error}\n{code}")),
        None => Ok(()),
    }
}

fn accept_with_program(name: &str, code: &str) -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("example.cvl"), code).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(["validate", "example.cvl"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    match output.status.success() {
        true => Ok(()),
        false => Err(format!(
            "{name}: {}\n{code}",
            String::from_utf8_lossy(&output.stderr)
        )),
    }
}

#[test]
fn examples_are_accepted() {
    let mut files = vec![
        root().join("README.md"),
        root().join("skills/caravel/SKILL.md"),
        root().join("skills/caravel-server/SKILL.md"),
    ];
    markdown_files(root().join("docs/src"), &mut files);
    let mut checked = 0;
    // Every failure at once: some examples only fail on some operating systems.
    let mut failures = vec![];
    for file in files {
        for code in docs::lua_examples(&fs::read_to_string(&file).unwrap()) {
            // The resources of the extras in Rust are in the program of Caravel, which this test is not.
            let accept = match file.components().any(|c| c.as_os_str() == "extras") {
                true => accept_with_program,
                false => accept,
            };
            failures.extend(accept(&file.display().to_string(), &code).err());
            checked += 1;
        }
    }
    failures.extend(accept("examples/nginx.cvl", &read("examples/nginx.cvl")).err());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(checked >= 10, "only found {checked} examples");
}

/// An assistant does what a skill says, so every command in it must exist. Those of the server are checked in `server/tests/docs.rs`.
#[test]
fn the_commands_in_the_skills_exist() {
    for skill in [
        "caravel",
        "caravel-agent",
        "caravel-module",
        "caravel-server",
    ] {
        let text = read(format!("skills/{skill}/SKILL.md"));
        assert!(text.starts_with(&format!("---\nname: {skill}\ndescription: ")));
        let commands = docs::commands_in(&text, "caravel");
        assert!(commands.len() > 5, "{skill}: {commands:?}");
        for words in commands {
            let unknown = docs::unknown_command::<caravel::cli::Cli>(&words);
            assert_eq!(unknown, None, "{skill}");
        }
    }
    let unknown = |words: [&str; 3]| {
        docs::unknown_command::<caravel::cli::Cli>(&words.map(String::from)).is_some()
    };
    assert!(unknown(["caravel", "agent", "restart"]));
    assert!(unknown(["caravel", "facts", "--nope"]));
    assert!(!unknown(["caravel", "apply", "--report"]));
    let found = docs::commands_in(
        "Use `caravel x 'a b'`.\n```sh\nsudo caravel y --z # why\ncaravel w | sh\n```\n`caravel` `caravel-server hosts`",
        "caravel",
    );
    assert_eq!(
        found,
        [
            vec!["caravel", "x", "a b"],
            vec!["caravel", "y", "--z"],
            vec!["caravel", "w"]
        ]
    );
}

/// Whoever adds a command for the agent or its settings has to explain it there too.
#[test]
fn the_skill_for_the_agent_has_all_of_it() {
    use clap::CommandFactory as _;
    let text = read("skills/caravel-agent/SKILL.md");
    let used = docs::commands_in(&text, "caravel");
    let all = caravel::cli::Cli::command();
    for group in ["agent", "config"] {
        let commands = all.find_subcommand(group).unwrap().get_subcommands();
        for command in commands.filter(|c| !c.is_hide_set() && c.get_name() != "help") {
            let name = command.get_name();
            assert!(
                used.iter()
                    .any(|words| words[1..].starts_with(&[group.into(), name.into()])),
                "the skill does not mention {group} {name}"
            );
        }
    }
    let blocks: Vec<&str> = text.split("```toml\n").skip(1).collect();
    assert_eq!(blocks.len(), 1);
    let settings = blocks[0].split("```").next().unwrap();
    caravel::config::parse(Path::new("config.toml"), settings).unwrap();
}

/// The lines on which a resource has two parameters or more.
fn crowded(code: &str) -> Vec<&str> {
    let re = |pattern: &str| regex::Regex::new(pattern).unwrap();
    let text = re(r#""(\\.|[^"\\])*"|`[^`]*`|\[\[.*?\]\]"#);
    let inner = re(r"(^|[^\w])\{[^{}]*\}|\([^()]*\)");
    let two = re(r"\b[A-Z]\w*(\.with)?\{[^{}]*\w\s*=[^{}]*,\s*\w+\s*=");
    let is_crowded = |line: &&str| {
        let mut line = text.replace_all(line, "0").into_owned();
        // A table or a call inside is one value, so what is in it does not count.
        loop {
            let shorter = inner.replace_all(&line, "${1}0").into_owned();
            if shorter == line {
                return two.is_match(&line);
            }
            line = shorter;
        }
    };
    code.lines().filter(is_crowded).collect()
}

/// A resource with several parameters is easier to read, and to compare in git, with each on a line of its own.
#[test]
fn every_parameter_has_a_line_of_its_own() {
    for bad in [
        r#"local a = File{ path = "/x", mode = "0644" }"#,
        r#"  caravel.web.Login.with{ on_change = { a, b }, path = f(1, 2),"#,
        r#"caravel apply -e 'caravel.core.File{ path = "/x", content = "a" }'"#,
    ] {
        assert_eq!(crowded(bad), [bad]);
    }
    for good in [
        r#"Package{ name = { "a", "b" } }"#,
        r#"File{ path = "/x, y = 1" }"#,
        "  vars = { a = 1, b = 2 },",
    ] {
        assert!(crowded(good).is_empty(), "{good}");
    }
    let mut files = vec![root().join("README.md"), root().join("CLAUDE.md")];
    for dir in ["docs", "skills", "samples", "examples"] {
        markdown_files(root().join(dir), &mut files);
        files_ending_in("cvl", root().join(dir), &mut files);
    }
    let mut found = vec![];
    for file in files {
        for line in crowded(&fs::read_to_string(&file).unwrap()) {
            // In running text, there is only one line.
            if !line.contains("`File{ ") && !line.contains("`caravel.") {
                found.push(format!("{}: {line}", file.display()));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The examples in a text that `caravel fmt` would change, each by its first line. They can be in comments. A part of a file,
/// such as a single parameter, does not parse, and is left out.
fn unformatted(text: &str) -> Vec<String> {
    let fence = regex::Regex::new(r"^([^`\w]*)```(?:lua|lua,ignore)$").unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut found = vec![];
    for (at, line) in lines.iter().enumerate() {
        let Some(before) = fence.captures(line).map(|c| c[1].to_string()) else {
            continue;
        };
        let code: Vec<&str> = lines[at + 1..]
            .iter()
            .map(|line| line.strip_prefix(&before).unwrap_or_default())
            .take_while(|line| *line != "```")
            .collect();
        let code = format!("{}\n", code.join("\n").trim_matches('\n'));
        if caravel::format::format(&code).is_ok_and(|new| new != code) {
            found.push(format!("{}: {}", at + 2, lines[at + 1]));
        }
    }
    found
}

/// What the docs show is what `caravel fmt` writes.
#[test]
fn the_examples_are_formatted() {
    let bad = "/// ```lua\n/// File{\n///   path = \"/x\",\n///   content = \"a\",\n/// }\n/// ```";
    assert_eq!(unformatted(bad), ["2: /// File{"]);
    assert_eq!(unformatted("- x\n  ```lua\n  f{ a = 1 }\n  ```").len(), 1);
    assert!(
        unformatted("```lua\nFile{\n  path    = \"/x\",\n  content = \"a\",\n}\n```").is_empty()
    );
    let mut files = vec![root().join("README.md"), root().join("CLAUDE.md")];
    for dir in ["docs", "skills"] {
        markdown_files(root().join(dir), &mut files);
    }
    for dir in ["src", "devkit/src"] {
        for ending in ["rs", "txt"] {
            files_ending_in(ending, root().join(dir), &mut files);
        }
    }
    let mut found = vec![];
    for file in files {
        // These are written from the crate `caravel-extras`, and follow with its next version.
        if file.starts_with(root().join("docs/src/reference/extras")) {
            continue;
        }
        for example in unformatted(&fs::read_to_string(&file).unwrap()) {
            found.push(format!("{}:{example}", file.display()));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn an_example_that_a_longer_block_shows_is_none() {
    let page = "````text\n```lua\nshown\n```\n````\n\n```lua\nrun\n```\n";
    assert_eq!(docs::lua_examples(page), ["run\n"]);
}

#[test]
fn a_bad_example_would_be_caught() {
    for code in [
        r#"caravel.core.File{ path = "/x", nope = 1 }"#,
        r#"caravel.core.File{ path = "relative" }"#,
        r#"caravel.core.File{ path = "/x", on_change = function() caravel.core.Exec{} end }"#,
    ] {
        assert!(accept("bad", code).is_err(), "{code}");
    }
}

/// On most systems, `man` does not care about capitals, and neither do the files of a Mac.
#[test]
fn every_man_page_has_a_name_of_its_own() {
    use clap::CommandFactory as _;
    let mut pages = caravel::docs::man_of_commands(caravel::cli::Cli::command(), 1);
    pages.extend(caravel::docs::man_of_resources().unwrap());
    let names: std::collections::BTreeSet<_> =
        pages.iter().map(|page| page.name.to_lowercase()).collect();
    assert_eq!(names.len(), pages.len());
    for name in ["caravel", "caravel-module-add", "caravel-file"] {
        assert!(names.contains(name), "{names:?}");
    }
    #[cfg(feature = "extras")]
    assert!(names.contains("caravel-tidy"), "{names:?}");

    let page = pages.iter().find(|page| page.name == "caravel-File");
    let text = page.unwrap().roff();
    for part in [
        ".TH \"caravel\\-File\" 7 ",
        "\ncaravel\\-File \\- A file, directory or symbolic link\n",
        "\n.TP\n\\fBowner\\fR (string or number)\n",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    for page in &pages {
        let text = page.roff();
        // A link that was not understood, or Markdown that is still there.
        for bad in ["](", "**", "|---"] {
            assert!(!text.contains(bad), "{} has {bad}", page.name);
        }
        assert!(text.is_ascii(), "{} is not ASCII", page.name);
    }
}

/// The table of a command once had the names that only the code knows, such as `<public>` for `<PUBLIC_KEY>`.
#[test]
fn arguments_have_the_names_of_the_usage_line() {
    let mut seen = 0;
    for page in ["cli", "server-cli"] {
        let text = read(format!("docs/src/reference/{page}.md"));
        for section in text.split("\n## ").skip(1) {
            let rows = section.lines().filter_map(|l| l.strip_prefix("| `<"));
            for row in rows {
                let (name, _) = row.split_once("` | ").unwrap();
                let name = format!("<{}", name.replace("\\|", "|"));
                let (usage, _) = section.split_once("| Argument |").unwrap();
                // One that can be omitted is in square brackets, and one of several may have no closing one.
                let bare = name.trim_matches(['<', '>']);
                let there = ["<", "["]
                    .iter()
                    .any(|open| usage.contains(&format!("{open}{bare}")));
                assert!(there, "{name} is not in the usage line of: {usage}");
                seen += 1;
            }
        }
    }
    assert!(seen > 50, "{seen}");
}
