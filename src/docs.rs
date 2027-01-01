//! Documentation generated from the doc comments on the resource types.
//!
//! `cargo run --example gendocs` writes the reference pages, the resource section of
//! the AI skill and the Luau type definitions. `tests/docs.rs` fails if the committed
//! copies differ or anything public lacks a doc comment.

mod book;
mod check;
pub mod luau;
mod man;

pub use caravel_protocol::release::BOOK;
use serde_json::Value;

pub use self::book::{
    MODULE_SKILL, Page, commands_page, generated, keys_page, module_skill, undocumented,
    undocumented_commands, undocumented_keys,
};
pub use self::check::{commands_in, unknown_command, unknown_commands, unmentioned};
use self::luau::luau_type;
pub use self::luau::{luau_definitions, luau_documentation};
pub use self::man::{ManPage, man_of_commands, man_of_resources};
use crate::module::Module;
use crate::report::{Mode, Status};
use crate::resource::{self, Kind, each_resource};
use crate::schema::{self, Field, fields, json_type, text};

/// Every resource.
pub fn resources() -> Vec<Kind> {
    macro_rules! describe_all {
        ($($resource:ty),*) => { vec![$(Kind::of::<$resource>()),*] };
    }
    each_resource!(describe_all)
}

/// The texts that a schema allows, in quotes.
fn choices(schema: &Value) -> Vec<String> {
    let all = schema::choices(schema).into_iter();
    all.map(|text| format!("\"{text}\"")).collect()
}

/// The same type in words for a table.
fn plain_type(schema: &Value) -> String {
    if let Some(explicit) = schema["x-type"].as_str() {
        return explicit.to_string();
    }
    let options = choices(schema);
    if !options.is_empty() {
        return options.join(", ");
    }
    match luau_type(schema).as_str() {
        "{ string }" => "list of strings".into(),
        "string | { string }" => "string or list of strings".into(),
        "{ number }" => "list of numbers".into(),
        "{ boolean }" => "list of booleans".into(),
        "{ [string]: string }" => "table of strings".into(),
        other => other.into(),
    }
}

/// A row of a table about a field.
fn row(name: &str, kind: &str, description: &str) -> String {
    format!("| `{name}` | {} | {} |\n", cell(kind), cell(description))
}

pub(crate) fn cell(text: &str) -> String {
    text.replace('\n', " ").replace('|', "\\|")
}

/// What the page of each core resource says about them. Pages elsewhere cannot link to the guide so.
const META: &str = "These [mean the same](../guide/resources.md#metaparameters) on every resource that has \
them. To set any parameter once for many declarations, use [`with`](../guide/resources.md#defaults).";

/// The page in the book of a resource of the extras, as in `reference/extras/tidy`.
pub fn extras_page(kind: &Kind) -> String {
    let (_, name) = kind.name.split_once('.').unwrap_or_default();
    format!("reference/extras/{}", name.to_lowercase())
}

/// Markdown for one resource, with headings starting at `level`.
fn markdown(doc: &Kind, title: &str, level: usize) -> String {
    let h = "#".repeat(level);
    let (description, examples) = with_examples(&doc.params);
    let mut out = format!("{h} {title}\n\n{description}\n\n");
    if !examples.is_empty() {
        out += &format!("{h}# Examples\n\n{examples}\n\n");
    }
    let (meta, own): (Vec<_>, Vec<_>) = fields(&doc.params).into_iter().partition(Field::meta);
    for (title, params) in [("Parameters", own), ("Metaparameters", meta)] {
        out += &format!("{h}# {title}\n\n| Name | Type | Description |\n|---|---|---|\n");
        for f in params {
            let required = if f.required { "**Required.** " } else { "" };
            let description = format!("{required}{}", f.description);
            out += &row(&f.name, &plain_type(&f.schema), &description);
        }
        out += "\n";
    }
    let (methods, values): (Vec<_>, Vec<_>) = fields(&doc.handle)
        .into_iter()
        .partition(|f| f.schema["x-action"] == true);
    out += &format!("{h}# Returns\n\n| Property | Type | Description |\n|---|---|---|\n");
    for f in values {
        out += &row(&f.name, &plain_type(&f.schema), &f.description);
    }
    if !methods.is_empty() {
        out += &format!("\n{h}# Methods\n\n| Method | Description |\n|---|---|\n");
        for f in methods {
            out += &format!("| `{}()` | {} |\n", f.name, cell(&f.description));
        }
    }
    if doc.get.is_some() {
        let short = doc.name.rsplit('.').next().unwrap_or_default();
        let names: Vec<_> = doc
            .names()
            .iter()
            .map(|f| format!("`{}`", f.name))
            .collect();
        // Not for those that are not there or not, such as a service.
        let has_absent = |f: &Field| f.name == "ensure" && f.description.contains("absent");
        let never = match fields(&doc.handle).iter().any(has_absent) {
            true => ", so `ensure` is never `\"absent\"` in what it returns",
            false => "",
        };
        out += &format!(
            "\n`{short}.get{{ ... }}` returns the same properties, apart from `changed`, and manages nothing. It takes only {}, and is an \
             error if there is no such thing{never}.\n",
            names.join(" and ")
        );
    }
    out
}

/// A field with its Luau type, as in `port: number?`.
fn typed(f: &Field) -> String {
    let kind = luau_type(&f.schema);
    match (f.required, kind.contains(['|', '>'])) {
        (true, _) => format!("{}: {kind}", f.name),
        (false, true) => format!("{}: ({kind})?", f.name),
        (false, false) => format!("{}: {kind}?", f.name),
    }
}

/// A resource's description, and the examples it ends with.
fn with_examples(schema: &Value) -> (String, String) {
    let text = text(schema);
    let at = text.find("```lua\n").unwrap_or(text.len());
    let (description, examples) = text.split_at(at);
    (description.trim_end().into(), examples.trim_end().into())
}

/// The code of the examples that a resource's description ends with.
pub fn examples(kind: &Kind) -> Vec<String> {
    let (_, examples) = with_examples(&kind.params);
    let blocks = examples.split("```lua\n").skip(1);
    let code = blocks.map(|block| block.split("```").next().unwrap_or_default());
    code.map(str::to_string).collect()
}

/// Parameters, properties and methods of a module's resource that have no comment.
pub fn unexplained(kind: &Kind) -> Vec<String> {
    let mut all = fields(&kind.params);
    all.extend(fields(&kind.handle));
    let silent = all.into_iter().filter(|f| f.description.is_empty());
    silent.map(|f| f.name).collect()
}

/// Markdown for a module, in the form of the reference pages.
pub fn module_page(module: &Module) -> String {
    let mut out = format!("# {}\n", module.name);
    for kind in module.kinds() {
        let title = format!("caravel.{}", kind.name);
        out += &format!("\n{}", markdown(kind, &title, 2));
    }
    out
}

/// How a page that `caravel module build` wrote starts.
pub const BUILT: &str = "<!-- Generated by `caravel module build`. Do not edit. -->\n";

/// The page of one of a module's resources.
pub fn resource_page(kind: &Kind) -> String {
    let title = format!("caravel.{}", kind.name);
    format!("{BUILT}\n{}", markdown(kind, &title, 1))
}

pub(crate) const GENERATED: &str =
    "<!-- Generated by `cargo run --example gendocs`. Do not edit. -->\n\n";

/// A table of the fields of an object schema. `absent` is what to call a field that may
/// have no value, for tables where that is worth saying.
fn table(title: &str, fields: Vec<Field>, absent: Option<&str>) -> String {
    let mut out = format!("| {title} | Type | Description |\n|---|---|---|\n");
    for f in fields {
        let mut kind = type_name(&f.schema);
        if let Some(word) = absent.filter(|_| !f.required) {
            kind += &format!(" or {word}");
        }
        out += &row(&f.name, &kind, &f.description);
    }
    out + "\n"
}

/// Like [`plain_type`], naming referenced objects and listing referenced enums.
pub fn type_name(schema: &Value) -> String {
    if let Some(explicit) = schema["x-type"].as_str() {
        return explicit.to_string();
    }
    let reference = |s: &Value| {
        s["$ref"]
            .as_str()
            .and_then(|r| r.rsplit('/').next())
            .map(str::to_string)
    };
    let option = ["anyOf", "oneOf"]
        .iter()
        .filter_map(|k| schema[*k].as_array())
        .flatten()
        .find_map(reference);
    if let Some(name) = reference(schema).or(option) {
        return match name.as_str() {
            "Mode" => choices(&resource::schema::<Mode>()).join(", "),
            "Status" => choices(&resource::schema::<Status>()).join(", "),
            _ => format!("{name} object"),
        };
    }
    match json_type(schema) {
        Some("array") => match type_name(&schema["items"]) {
            table if table.starts_with("table") => "list of objects".into(),
            item => format!("list of {item}s"),
        },
        Some("object") => match reference(&schema["additionalProperties"]) {
            Some(inner) => format!("table of {inner} objects"),
            None => match schema["additionalProperties"]["type"].as_str() {
                Some("string") => "table of strings".into(),
                Some("array") => "table of lists".into(),
                _ => "object".into(),
            },
        },
        _ => plain_type(schema),
    }
}

/// The page about writing modules, at the part for this kind.
pub fn guide_to_modules(rust: bool) -> String {
    let section = match rust {
        true => "writing-a-module-in-rust",
        false => "writing-a-module",
    };
    format!("{BOOK}guide/modules/#{section}")
}

/// A starter file with the names filled in, apart from FILE.
pub fn starter(text: &str, module: &str, resource: &str, guide: &str) -> String {
    text.replace("GUIDE", guide)
        .replace("MODULE", module)
        .replace("RESOURCE", resource)
}

/// The contents of each ```` ```lua ```` block, apart from those that a block with a longer fence shows.
pub fn lua_examples(markdown: &str) -> Vec<String> {
    let mut blocks = vec![];
    let mut current: Option<String> = None;
    // The fence that ends the longer block that this line is in.
    let mut outer: Option<&str> = None;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some(fence) = outer {
            if trimmed == fence {
                outer = None;
            }
            continue;
        }
        match &mut current {
            None if trimmed == "```lua" => current = Some(String::new()),
            None if trimmed.starts_with("````") => {
                let end = trimmed.find(|c| c != '`').unwrap_or(trimmed.len());
                outer = trimmed.get(..end);
            }
            None => {}
            Some(_) if trimmed == "```" => blocks.extend(current.take()),
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
        }
    }
    blocks
}
