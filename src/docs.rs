//! Documentation generated from the doc comments on the resource types.
//!
//! `cargo run --example gendocs` writes the reference pages, the resource section of
//! the AI skill and the Luau type definitions. `tests/docs.rs` fails if the committed
//! copies differ or anything public lacks a doc comment.

use schemars::generate::SchemaSettings;
use serde_json::{Map, Value};

use crate::resource::{CommonParams, Resource, each_resource};

const SKILL: &str = "skills/caravel/SKILL.md";
const BEGIN: &str = "<!-- BEGIN GENERATED: cargo run --example gendocs -->\n";
const END: &str = "<!-- END GENERATED -->\n";

fn schema<T: schemars::JsonSchema>() -> Value {
    SchemaSettings::default()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

/// Names a handle of this resource can be indexed with.
pub fn properties<R: Resource>() -> Vec<String> {
    fields(&schema::<R::Handle>())
        .into_iter()
        .map(|f| f.name)
        .collect()
}

/// One resource as the documentation sees it.
pub struct Doc {
    pub name: &'static str,
    pub actions: &'static [&'static str],
    params: Value,
    handle: Value,
}

struct Field {
    name: String,
    schema: Value,
    description: String,
    required: bool,
}

fn describe<R: Resource>() -> Doc {
    let mut params = schema::<R>();
    let common = schema::<CommonParams>();
    if let (Some(into), Some(from)) = (
        params["properties"].as_object_mut(),
        common["properties"].as_object(),
    ) {
        into.extend(from.clone());
    }
    Doc {
        name: R::TYPE,
        actions: R::ACTIONS,
        params,
        handle: schema::<R::Handle>(),
    }
}

/// Every resource.
pub fn resources() -> Vec<Doc> {
    macro_rules! describe_all {
        ($($resource:ty),*) => { vec![$(describe::<$resource>()),*] };
    }
    each_resource!(describe_all)
}

fn text(schema: &Value) -> String {
    schema["description"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The properties of an object schema, required ones first.
fn fields(schema: &Value) -> Vec<Field> {
    let empty = Map::new();
    let required: Vec<&str> = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut fields: Vec<Field> = schema["properties"]
        .as_object()
        .unwrap_or(&empty)
        .iter()
        .map(|(name, schema)| Field {
            name: name.clone(),
            description: text(schema),
            required: required.contains(&name.as_str()),
            schema: schema.clone(),
        })
        .collect();
    fields.sort_by_key(|f| !f.required);
    fields
}

/// The allowed strings of an enum schema.
fn choices(schema: &Value) -> Vec<String> {
    let quoted = |v: &Value| v.as_str().map(|s| format!("\"{s}\""));
    if let Some(values) = schema["enum"].as_array() {
        return values.iter().filter_map(quoted).collect();
    }
    // A documented variant appears as its own `const`.
    ["oneOf", "anyOf"]
        .iter()
        .filter_map(|k| schema[*k].as_array())
        .flatten()
        .flat_map(|s| {
            let mut found = choices(s);
            found.extend(quoted(&s["const"]));
            found
        })
        .collect()
}

/// A schema as a Luau type, ignoring whether it may be nil.
fn luau_type(schema: &Value) -> String {
    if let Some(explicit) = schema["x-luau"].as_str() {
        return explicit.to_string();
    }
    if let Some(reference) = schema["$ref"].as_str() {
        return fact_type(reference.rsplit('/').next().unwrap_or_default());
    }
    let options = choices(schema);
    if !options.is_empty() {
        return options.join(" | ");
    }
    let kind = match &schema["type"] {
        Value::Array(kinds) => kinds.iter().find(|k| *k != "null"),
        kind => Some(kind),
    };
    match kind.and_then(Value::as_str) {
        Some("string") => "string".into(),
        Some("boolean") => "boolean".into(),
        Some("integer" | "number") => "number".into(),
        Some("array") => format!("{{ {} }}", luau_type(&schema["items"])),
        Some("object") => format!(
            "{{ [string]: {} }}",
            luau_type(&schema["additionalProperties"])
        ),
        _ => schema["anyOf"]
            .as_array()
            .and_then(|all| all.iter().find(|s| s["type"] != "null"))
            .map_or_else(|| "any".into(), luau_type),
    }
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
        "{ number }" => "list of numbers".into(),
        "{ boolean }" => "list of booleans".into(),
        "{ [string]: string }" => "table of strings".into(),
        other => other.into(),
    }
}

fn cell(text: &str) -> String {
    text.replace('\n', " ").replace('|', "\\|")
}

/// Markdown for one resource, with headings starting at `level`.
fn markdown(doc: &Doc, title: &str, level: usize) -> String {
    let h = "#".repeat(level);
    let mut out = format!("{h} {title}\n\n{}\n\n", text(&doc.params));
    out += &format!("{h}# Parameters\n\n| Name | Type | Description |\n|---|---|---|\n");
    for f in fields(&doc.params) {
        let required = if f.required { "**Required.** " } else { "" };
        out += &format!(
            "| `{}` | {} | {required}{} |\n",
            f.name,
            cell(&plain_type(&f.schema)),
            cell(&f.description)
        );
    }
    let (methods, values): (Vec<_>, Vec<_>) = fields(&doc.handle)
        .into_iter()
        .partition(|f| f.schema["x-action"] == true);
    out += &format!("\n{h}# Returns\n\n| Property | Type | Description |\n|---|---|---|\n");
    for f in values {
        out += &format!(
            "| `{}` | {} | {} |\n",
            f.name,
            cell(&plain_type(&f.schema)),
            cell(&f.description)
        );
    }
    if !methods.is_empty() {
        out += &format!("\n{h}# Methods\n\n| Method | Description |\n|---|---|\n");
        for f in methods {
            out += &format!("| `{}()` | {} |\n", f.name, cell(&f.description));
        }
    }
    out
}

/// `text` as a Luau doc comment, which editors show on hover and completion.
fn comment(indent: &str, text: &str) -> String {
    text.lines()
        .map(|line| format!("{indent}--- {line}").trim_end().to_string() + "\n")
        .collect()
}

fn luau_table(name: &str, schema: &Value) -> String {
    let mut out = format!("export type {name} = {{\n");
    for f in fields(schema) {
        out += &comment("    ", &f.description);
        let kind = luau_type(&f.schema);
        let nullable = !f.required;
        let kind = match (nullable, kind.contains(['|', '>'])) {
            (true, true) => format!("({kind})?"),
            (true, false) => format!("{kind}?"),
            (false, _) => kind,
        };
        out += &format!("    {}: {kind},\n", f.name);
    }
    out + "}\n\n"
}

/// The Luau name of a type in fact-rs.
fn fact_type(name: &str) -> String {
    format!("Facts{name}")
}

/// The types behind the built-in sections of `facts`, by their name in fact-rs, and
/// the schema of `facts` itself.
fn fact_schemas() -> (Map<String, Value>, Value) {
    let root = SchemaSettings::default()
        .into_generator()
        .into_root_schema_for::<fact_rs::Facts>()
        .to_value();
    let types = root["$defs"].as_object().cloned().unwrap_or_default();
    (types, root)
}

/// Fields of a facts type. fact-rs writes for JSON, where Lua's `nil` is null.
fn fact_fields(schema: &Value) -> Vec<Field> {
    let mut fields = fields(schema);
    for f in &mut fields {
        f.description = f
            .description
            .replace("Null", "`nil`")
            .replace("null", "`nil`");
        // Every key is always there; the ones that may be null say so in their type.
        f.required = !(f.schema["type"].as_array().into_iter())
            .chain(f.schema["anyOf"].as_array())
            .flatten()
            .any(|t| t == "null" || t["type"] == "null");
    }
    fields
}

fn luau_facts() -> String {
    let (types, root) = fact_schemas();
    let mut out = String::new();
    for (name, schema) in &types {
        out += &format!("export type {} = {{\n", fact_type(name));
        for f in fact_fields(schema) {
            let optional = if f.required { "" } else { "?" };
            out += &comment("    ", &f.description);
            out += &format!("    {}: {}{optional},\n", f.name, luau_type(&f.schema));
        }
        out += "}\n\n";
    }
    out += "declare facts: {\n";
    for f in fact_fields(&root) {
        // Reading a missing section stops the run, so it is never nil.
        out += &comment("    ", &f.description);
        out += &format!("    {}: {},\n", f.name, luau_type(&f.schema));
    }
    out + "    --- Custom facts, from `/etc/caravel/facts.d`.\n    [string]: any,\n}\n"
}

fn luau_definitions(docs: &[Doc]) -> String {
    let mut out = String::from(
        "-- Generated by `cargo run --example gendocs`. Do not edit.\n\
         -- Luau type definitions for Caravel manifests, for editor completion.\n\n",
    );
    for d in docs {
        out += &luau_table(&format!("{}Params", d.name), &d.params);
        out += &luau_table(&format!("{}Handle", d.name), &d.handle);
    }
    out += "declare caravel: {\n    core: {\n";
    for d in docs {
        out += &comment("        ", &text(&d.params));
        out += &format!("        {0}: (params: {0}Params) -> {0}Handle,\n", d.name);
    }
    out + "    },\n}\n\n" + &luau_facts()
}

/// Descriptions of parameters in luau-lsp's documentation format. It does not take
/// them from the definitions' comments when completing keys inside `File{ ... }`.
fn luau_documentation(docs: &[Doc]) -> String {
    let mut out = Map::new();
    for d in docs {
        for f in fields(&d.params) {
            out.insert(
                format!("@caravel/globaltype/{}Params.{}", d.name, f.name),
                serde_json::json!({
                    "documentation": f.description,
                    "keys": {},
                    "learn_more_link": "",
                    "code_sample": "",
                }),
            );
        }
    }
    format!("{:#}\n", Value::Object(out))
}

/// Every generated file, as (path relative to the repository, contents). `skill` is
/// the current skill file, whose marked section is replaced.
pub fn generated(skill: &str) -> anyhow::Result<Vec<(String, String)>> {
    let docs = resources();
    let mut files = vec![];
    let mut sections = String::new();
    for d in &docs {
        let page = format!(
            "<!-- Generated by `cargo run --example gendocs`. Do not edit. -->\n\n{}",
            markdown(d, d.name, 1)
        );
        files.push((
            format!("docs/src/reference/{}.md", d.name.to_lowercase()),
            page,
        ));
        sections += &markdown(d, &format!("caravel.core.{}", d.name), 3);
        sections.push('\n');
    }
    let (before, rest) = skill
        .split_once(BEGIN)
        .ok_or_else(|| anyhow::anyhow!("{SKILL} has lost its begin marker"))?;
    let (_, after) = rest
        .split_once(END)
        .ok_or_else(|| anyhow::anyhow!("{SKILL} has lost its end marker"))?;
    files.push((
        SKILL.into(),
        format!("{before}{BEGIN}{sections}{END}{after}"),
    ));
    files.push(("types/caravel.d.luau".into(), luau_definitions(&docs)));
    files.push(("types/caravel.docs.json".into(), luau_documentation(&docs)));
    Ok(files)
}

/// Public things that have no doc comment.
pub fn undocumented() -> Vec<String> {
    let mut missing = vec![];
    let (types, root) = fact_schemas();
    for (name, schema) in types.iter().chain([(&"Facts".to_string(), &root)]) {
        for f in fact_fields(schema) {
            if f.description.is_empty() {
                missing.push(format!("fact-rs {name} field {}", f.name));
            }
        }
    }
    for d in resources() {
        if text(&d.params).is_empty() {
            missing.push(d.name.to_string());
        }
        for (what, schema) in [("parameter", &d.params), ("property", &d.handle)] {
            for f in fields(schema) {
                if f.description.is_empty() {
                    missing.push(format!("{} {what} {}", d.name, f.name));
                }
            }
        }
        // Every method needs a documented field on the handle, and vice versa.
        let declared: Vec<String> = fields(&d.handle)
            .into_iter()
            .filter(|f| f.schema["x-action"] == true)
            .map(|f| f.name)
            .collect();
        for action in d.actions {
            if !declared.iter().any(|n| n == action) {
                missing.push(format!("{} method {action}", d.name));
            }
        }
        for name in declared {
            if !d.actions.contains(&name.as_str()) {
                missing.push(format!("{} method {name} is not implemented", d.name));
            }
        }
    }
    missing
}

/// The contents of each ```` ```lua ```` block.
pub fn lua_examples(markdown: &str) -> Vec<String> {
    let mut blocks = vec![];
    let mut current: Option<String> = None;
    for line in markdown.lines() {
        match &mut current {
            None if line.trim() == "```lua" => current = Some(String::new()),
            None => {}
            Some(_) if line.trim() == "```" => blocks.extend(current.take()),
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
        }
    }
    blocks
}
