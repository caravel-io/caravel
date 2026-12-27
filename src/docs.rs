//! Documentation generated from the doc comments on the resource types.
//!
//! `cargo run --example gendocs` writes the reference pages, the resource section of
//! the AI skill and the Luau type definitions. `tests/docs.rs` fails if the committed
//! copies differ or anything public lacks a doc comment.

use std::collections::HashSet;

use clap::CommandFactory;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

use crate::cli::Cli;
use crate::config;
use crate::engine;
use crate::module::{LuauResource, Module, pages};
use crate::project;
use crate::report::{Change, Mode, Report, ResourceReport, Status, Summary};
use crate::resource::{self, Kind, each_resource, schema};
use crate::secrets;

/// Where the book is published.
pub const BOOK: &str = "https://caravel-io.github.io/caravel/";

const SKILL: &str = "skills/caravel/SKILL.md";
const BEGIN: &str = "<!-- BEGIN GENERATED: cargo run --example gendocs -->\n";
const END: &str = "<!-- END GENERATED -->\n";

struct Field {
    name: String,
    schema: Value,
    description: String,
    required: bool,
}

impl Field {
    /// A metaparameter, rather than one about the resource itself.
    fn meta(&self) -> bool {
        self.schema["x-meta"] == true
    }
}

/// Every resource.
pub fn resources() -> Vec<Kind> {
    macro_rules! describe_all {
        ($($resource:ty),*) => { vec![$(Kind::of::<$resource>()),*] };
    }
    each_resource!(describe_all)
}

fn text(schema: &Value) -> String {
    schema["description"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The properties of an object schema, required ones first and metaparameters last.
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
    fields.sort_by_key(|f| (f.meta(), !f.required));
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
    match json_type(schema) {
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

/// The type of a schema apart from null: `"object"` for `["object", "null"]`.
fn json_type(schema: &Value) -> Option<&str> {
    let kind = match &schema["type"] {
        Value::Array(kinds) => kinds.iter().find(|k| *k != "null"),
        kind => Some(kind),
    };
    kind.and_then(Value::as_str)
}

/// A row of a table about a field.
fn row(name: &str, kind: &str, description: &str) -> String {
    format!("| `{name}` | {} | {} |\n", cell(kind), cell(description))
}

fn cell(text: &str) -> String {
    text.replace('\n', " ").replace('|', "\\|")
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
    out
}

/// `text` as a Luau doc comment, which editors show on hover and completion.
fn comment(indent: &str, text: &str) -> String {
    text.lines()
        .map(|line| format!("{indent}--- {line}").trim_end().to_string() + "\n")
        .collect()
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

/// What editors show for a resource. Always in this order: a link to its documentation, what
/// it is in a paragraph, every parameter with its type, examples, then the rest of the
/// description.
fn hover(kind: &Kind, link: Option<&str>) -> String {
    let (description, examples) = with_examples(&kind.params);
    let (summary, details) = description.split_once("\n\n").unwrap_or((&description, ""));
    let parameters: Vec<String> = fields(&kind.params).iter().map(typed).collect();
    let parameters = format!("```luau\n{}\n```", parameters.join("\n"));
    let link = link.map(|url| format!("[Documentation]({url})"));
    let mut parts = vec![link.unwrap_or_default(), summary.to_string()];
    for (title, text) in [
        ("Parameters", parameters.as_str()),
        ("Examples", &examples),
        ("Details", details),
    ] {
        if !text.is_empty() {
            parts.push(format!("### {title}\n\n{text}"));
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.join("\n\n")
}

fn luau_table(name: &str, schema: &Value) -> String {
    let mut out = format!("export type {name} = {{\n");
    let mut meta = false;
    for f in fields(schema) {
        if f.meta() && !meta {
            meta = true;
            out += "\n    -- Metaparameters\n";
        }
        out += &comment("    ", &f.description);
        out += &format!("    {},\n", typed(&f));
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
    let mut types = root["$defs"].as_object().cloned().unwrap_or_default();
    // Caravel's own, which look like the others.
    types.insert("Caravel".into(), schema::<engine::CaravelFacts>());
    let mut root = root;
    root["properties"][engine::OWN_FACTS] = json!({
        "$ref": "#/$defs/Caravel",
        "description": "Caravel itself.",
    });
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

/// The facts that are tables with keys of their own, such as `interfaces`.
pub fn fact_maps() -> HashSet<String> {
    let (types, root) = fact_schemas();
    let all = types.values().chain([&root]).flat_map(fields);
    all.filter(|f| f.schema["additionalProperties"].is_object())
        .map(|f| f.name)
        .collect()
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

/// The start of the names of a resource's types.
fn type_prefix(kind: &Kind) -> String {
    kind.name.replace('.', "_")
}

/// `name: { resources },` as a field of `caravel`. `link` is where a resource's page is.
fn luau_group(name: &str, kinds: &[&Kind], link: impl Fn(&Kind) -> Option<String>) -> String {
    let mut out = format!("    {name}: {{\n");
    for kind in kinds {
        out += &comment("        ", &hover(kind, link(kind).as_deref()));
        let short = kind.name.rsplit('.').next().unwrap_or_default();
        let prefix = type_prefix(kind);
        out += &format!("        {short}: (params: {prefix}Params) -> {prefix}Handle,\n");
    }
    out + "    },\n"
}

/// Type definitions for editors: core resources, and those of `modules`.
pub fn luau_definitions(modules: &[Module]) -> String {
    let core = resources();
    let mut out = String::from(
        "-- Generated by `cargo run --example gendocs`. Do not edit.\n\
         -- Luau type definitions for Caravel manifests, for editor completion.\n\n",
    );
    out += &comment(
        "",
        "A file, for the parameters of a module. A relative path starts at the base of\nthe \
         project that uses the module.",
    );
    out += "export type Path = string\n\n";
    out += &comment("", "What `on_change` takes: a function, or a list of them.");
    out += "export type OnChange = (() -> ()) | { () -> () }\n\n";
    for kind in every_kind(&core, modules) {
        out += &luau_table(&format!("{}Params", type_prefix(kind)), &kind.params);
        out += &luau_table(&format!("{}Handle", type_prefix(kind)), &kind.handle);
    }
    out += "declare caravel: {\n";
    out += &luau_group("core", &core.iter().collect::<Vec<_>>(), |kind| {
        Some(format!("{BOOK}reference/{}/", kind.name.to_lowercase()))
    });
    for module in modules {
        let kinds: Vec<&Kind> = module.resources.iter().map(|r| &r.kind).collect();
        let links = pages::links(module);
        out += &luau_group(&module.name, &kinds, |kind| {
            let at = kinds.iter().position(|k| k.name == kind.name)?;
            links.get(at)?.clone()
        });
    }
    out += &comment(
        "    ",
        "Decrypt a value made by `caravel secrets`. See the secrets chapter.",
    );
    out += "    secret: (value: string) -> string,\n";
    out += &comment(
        "    ",
        "Marks a value for `caravel secrets encrypt` or `caravel secrets edit` to encrypt.",
    );
    out += "    encrypt: (value: string) -> string,\n";
    out + "}\n\n" + &luau_facts()
}

/// Descriptions of parameters in luau-lsp's documentation format. It does not take
/// them from the definitions' comments when completing keys inside `File{ ... }`.
pub fn luau_documentation(modules: &[Module]) -> String {
    let mut out = Map::new();
    for d in every_kind(&resources(), modules) {
        for f in fields(&d.params) {
            out.insert(
                format!("@caravel/globaltype/{}Params.{}", type_prefix(d), f.name),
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

fn every_kind<'a>(core: &'a [Kind], modules: &'a [Module]) -> impl Iterator<Item = &'a Kind> {
    let resources = modules.iter().flat_map(|m| &m.resources);
    core.iter().chain(resources.map(|r| &r.kind))
}

/// Markdown for a module, in the form of the reference pages.
pub fn module_page(module: &Module) -> String {
    let mut out = format!("# {}\n", module.name);
    for resource in &module.resources {
        let title = format!("caravel.{}", resource.kind.name);
        out += &format!("\n{}", markdown(&resource.kind, &title, 2));
    }
    out
}

/// How a page that `caravel module build` wrote starts.
pub const BUILT: &str = "<!-- Generated by `caravel module build`. Do not edit. -->\n";

/// The page of one of a module's resources.
pub fn resource_page(resource: &LuauResource) -> String {
    let title = format!("caravel.{}", resource.kind.name);
    format!("{BUILT}\n{}", markdown(&resource.kind, &title, 1))
}

const GENERATED: &str = "<!-- Generated by `cargo run --example gendocs`. Do not edit. -->\n\n";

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
fn type_name(schema: &Value) -> String {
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

fn facts_page() -> String {
    let (types, root) = fact_schemas();
    let mut out = format!(
        "{GENERATED}# Facts\n\nWhat the `facts` table holds. `caravel facts` shows the values \
         on a host. A value that is unknown is `nil`; reading a section that could not be \
         gathered stops the run. Custom facts appear beside these sections.\n\n## Sections\n\n"
    );
    out += &table("Section", fact_fields(&root), None);
    for (name, schema) in &types {
        out += &format!("## {name}\n\n{}\n\n", text(schema).replace("Null", "`nil`"));
        out += &table("Name", fact_fields(schema), Some("`nil`"));
    }
    out
}

fn config_page() -> String {
    let schema = project::config_schema();
    let mut out = format!(
        "{GENERATED}# {}\n\n{}\n\n{}",
        project::CONFIG_FILE,
        text(&schema),
        table("Key", fields(&schema), None),
    );
    for (name, schema) in config_sections() {
        out += &format!("## `[{name}]`\n\n{}\n\n", text(&schema));
        out += &table("Key", fields(&schema), None);
    }
    out
}

/// The settings of a machine.
fn settings_page() -> String {
    let schema = schema_with_defs::<config::Config>();
    let source = schema_with_defs::<config::Source>();
    format!(
        "{GENERATED}# Machine settings\n\n{}\n\n{}## `[source]`\n\n{}\n\n{}",
        text(&schema),
        table("Key", fields(&schema), None),
        text(&source),
        table("Key", fields(&source), None),
    )
}

/// The tables of `Caravel.toml` that have a section of their own.
fn config_sections() -> [(&'static str, Value); 3] {
    [
        ("module", schema_with_defs::<project::ModuleConfig>()),
        (
            "dependencies",
            schema_with_defs::<project::DependencyConfig>(),
        ),
        ("secrets", schema_with_defs::<secrets::Config>()),
    ]
}

fn report_page() -> String {
    let report = schema_with_defs::<Report>();
    let mut out = format!("{GENERATED}# Run report\n\n{}\n\n", text(&report));
    out += "## Top level\n\n";
    out += &table("Field", fields(&report), None);
    for (title, schema) in [
        (
            "Entries of `resources`",
            schema_with_defs::<ResourceReport>(),
        ),
        ("Entries of `changes`", schema_with_defs::<Change>()),
        ("`summary`", schema_with_defs::<Summary>()),
    ] {
        out += &format!("## {title}\n\n");
        out += &table("Field", fields(&schema), None);
    }
    out += "## Status values\n\n| Status | Meaning |\n|---|---|\n";
    let status = schema::<Status>();
    for variant in status["oneOf"].as_array().into_iter().flatten() {
        let names = variant["enum"].as_array().cloned().unwrap_or_default();
        for name in names.iter().chain([&variant["const"]]) {
            if let Some(name) = name.as_str() {
                out += &format!("| `{name}` | {} |\n", cell(&text(variant)));
            }
        }
    }
    out
}

/// Nested types stay as references, so tables can name them.
fn schema_with_defs<T: schemars::JsonSchema>() -> Value {
    SchemaSettings::default()
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

/// Every command, from the same definitions that parse the command line.
fn command_page() -> String {
    let mut root = Cli::command();
    root.build();
    let mut out = format!(
        "{GENERATED}# Command line\n\nEvery command exits with 0 on success and 1 on failure; a \
         mistake in the command line itself exits with 2. `caravel apply --check` exits with 0 \
         even when something would change: the report's `status` tells the two apart.\n\n\
         Add `--help` to any command for the same information in your terminal, and \
         `--no-color` to print without colours. `--config FILE` uses that file for the \
         [settings of this machine](config-toml.md).\n\n"
    );
    commands(&root, "caravel", &mut out);
    out
}

fn commands(command: &clap::Command, path: &str, out: &mut String) {
    let visible: Vec<&clap::Command> = command
        .get_subcommands()
        .filter(|c| c.get_name() != "help" && !c.is_hide_set())
        .collect();
    if !visible.is_empty() {
        if path != "caravel" {
            *out += &format!("## {path}\n\n{}.\n\n", about(command));
        }
        for sub in visible {
            commands(sub, &format!("{path} {}", sub.get_name()), out);
        }
        return;
    }
    let usage = command.clone().render_usage().to_string();
    let usage = usage.trim_start_matches("Usage: ");
    *out += &format!("## {path}\n\n");
    match command.get_long_about() {
        Some(long) => *out += &format!("```text\n{long}\n```\n\n"),
        None => *out += &format!("{}.\n\n", about(command)),
    }
    *out += &format!("```text\n{usage}\n```\n\n");
    let args: Vec<&clap::Arg> = command
        .get_arguments()
        // The introduction describes those that every command has.
        .filter(|a| !a.is_global_set() && !matches!(a.get_id().as_str(), "help" | "version"))
        .collect();
    if args.is_empty() {
        return;
    }
    *out += "| Argument | Description | Default |\n|---|---|---|\n";
    for arg in args {
        let name = match (arg.get_long(), arg.get_short()) {
            (Some(long), Some(short)) => format!("--{long}`, `-{short}"),
            (Some(long), None) => format!("--{long}"),
            (None, _) => format!("<{}>", arg.get_id().as_str()),
        };
        let help = arg.get_help().map(ToString::to_string).unwrap_or_default();
        // Switches report "false", which says nothing.
        let default = arg
            .get_default_values()
            .iter()
            .filter(|v| arg.get_action().takes_values() && !v.is_empty())
            .map(|v| format!("`{}`", v.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ");
        *out += &format!("| `{name}` | {} | {default} |\n", cell(&help));
    }
    out.push('\n');
}

fn about(command: &clap::Command) -> String {
    command
        .get_about()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// Commands and arguments without help text.
fn unhelped(command: &clap::Command, path: &str, missing: &mut Vec<String>) {
    if command.get_about().is_none() {
        missing.push(format!("command {path}"));
    }
    for arg in command.get_arguments() {
        if arg.get_help().is_none() && arg.get_id() != "help" && arg.get_id() != "version" {
            missing.push(format!("{path} argument {}", arg.get_id()));
        }
    }
    for sub in command.get_subcommands().filter(|c| c.get_name() != "help") {
        unhelped(sub, &format!("{path} {}", sub.get_name()), missing);
    }
}

/// Every generated file, as (path relative to the repository, contents). `skill` is
/// the current skill file, whose marked section is replaced.
pub fn generated(skill: &str) -> anyhow::Result<Vec<(String, String)>> {
    let docs = resources();
    let mut files = vec![];
    let mut sections = String::new();
    for d in &docs {
        let page = format!("{GENERATED}{}", markdown(d, &d.name, 1));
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
    for (name, page) in [
        ("cli", command_page()),
        ("facts", facts_page()),
        ("caravel-toml", config_page()),
        ("config-toml", settings_page()),
        ("report", report_page()),
    ] {
        files.push((format!("docs/src/reference/{name}.md"), page));
    }
    files.push(("types/caravel.d.luau".into(), luau_definitions(&[])));
    files.push(("types/caravel.docs.json".into(), luau_documentation(&[])));
    Ok(files)
}

/// Public things that have no doc comment.
pub fn undocumented() -> Vec<String> {
    let mut missing = vec![];
    unhelped(&Cli::command(), "caravel", &mut missing);
    let sections = config_sections().into_iter();
    for (name, schema) in sections.chain([
        ("Caravel.toml", project::config_schema()),
        ("config.toml", schema_with_defs::<config::Config>()),
        ("report", schema_with_defs::<Report>()),
        ("report entry", schema_with_defs::<ResourceReport>()),
        ("report change", schema_with_defs::<Change>()),
        ("report summary", schema_with_defs::<Summary>()),
    ]) {
        for f in fields(&schema) {
            if f.description.is_empty() {
                missing.push(format!("{name} field {}", f.name));
            }
        }
    }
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
            missing.push(d.name.clone());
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
        for action in &d.actions {
            if !declared.iter().any(|n| n == action) {
                missing.push(format!("{} method {action}", d.name));
            }
        }
        for name in declared {
            if !d.actions.contains(&name) {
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
