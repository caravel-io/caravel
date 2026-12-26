//! The documentation is complete, current, and its examples are accepted.

use std::fs;
use std::path::{Path, PathBuf};

use caravel::docs;
use caravel::engine::{self, Options};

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
    for (path, contents) in docs::generated(&read("skills/caravel/SKILL.md")).unwrap() {
        assert!(
            fs::read_to_string(root().join(&path)).is_ok_and(|c| c == contents),
            "{path} is out of date: run `cargo run --example gendocs`"
        );
    }
}

fn markdown_files(dir: PathBuf, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            markdown_files(path, found);
        } else if path.extension().is_some_and(|e| e == "md") {
            found.push(path);
        }
    }
}

/// Hovering a resource in an editor shows the comment above it in the definitions.
#[test]
fn every_resource_has_hover_docs_with_an_example() {
    let types = read("types/caravel.d.luau");
    for resource in docs::resources() {
        let entry = format!("        {}: (params:", resource.name);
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
    let options = Options {
        check: true,
        validate_only: true,
        ..Options::default()
    };
    caravel::output::silence();
    let report = engine::apply(&manifest, options).unwrap();
    match report.error {
        Some(error) => Err(format!("{name}: {error}\n{code}")),
        None => Ok(()),
    }
}

#[test]
fn examples_are_accepted() {
    let mut files = vec![
        root().join("README.md"),
        root().join("skills/caravel/SKILL.md"),
    ];
    markdown_files(root().join("docs/src"), &mut files);
    let mut checked = 0;
    // Every failure at once: some examples only fail on some operating systems.
    let mut failures = vec![];
    for file in files {
        for code in docs::lua_examples(&fs::read_to_string(&file).unwrap()) {
            failures.extend(accept(&file.display().to_string(), &code).err());
            checked += 1;
        }
    }
    failures.extend(accept("examples/nginx.cvl", &read("examples/nginx.cvl")).err());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(checked >= 10, "only found {checked} examples");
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
