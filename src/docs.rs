//! Documentation generated from the doc comments on the resource types.
//!
//! `cargo run --example gendocs` writes the reference pages, the resource section of
//! the AI skill and the Luau type definitions. `tests/docs.rs` fails if the committed
//! copies differ or anything public lacks a doc comment.

use clap::CommandFactory;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value};

use crate::cli::Cli;
use crate::config;
use crate::engine;
use crate::module::{Module, pages};
use crate::project;
use crate::report::{Change, Mode, Report, ResourceReport, Status, Summary};
use crate::resource::{self, Kind, each_resource};
use crate::schema::{self, Field, fields, json_type, text};

/// Where the book is published.
pub const BOOK: &str = "https://caravel-io.github.io/caravel/";

const SKILL: &str = "skills/caravel/SKILL.md";
/// The skill for writing modules, which [`module_skill`] makes.
pub const MODULE_SKILL: &str = "skills/caravel-module/SKILL.md";
const BEGIN: &str = "<!-- BEGIN GENERATED: cargo run --example gendocs -->\n";
const END: &str = "<!-- END GENERATED -->\n";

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
        // A table with names of its own.
        Some("object") if schema["properties"].is_object() => {
            let fields: Vec<String> = fields(schema).iter().map(typed).collect();
            format!("{{ {} }}", fields.join(", "))
        }
        Some("object") => format!(
            "{{ [string]: {} }}",
            luau_type(&schema["additionalProperties"])
        ),
        _ => {
            let all = schema["anyOf"].as_array().into_iter().flatten();
            let all = all.filter(|s| s["type"] != "null").map(luau_type);
            match all.collect::<Vec<_>>() {
                all if all.is_empty() => "any".into(),
                all => all.join(" | "),
            }
        }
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

/// Parameters, properties and methods of a module's resource that have no comment.
pub fn unexplained(kind: &Kind) -> Vec<String> {
    let mut all = fields(&kind.params);
    all.extend(fields(&kind.handle));
    let silent = all.into_iter().filter(|f| f.description.is_empty());
    silent.map(|f| f.name).collect()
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

/// A schema as a type in Luau, with its comments.
pub(crate) fn luau_table(name: &str, schema: &Value) -> String {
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

/// The types of a resource with defaults, and of what `with` takes. Any parameter may be a default, so
/// a declaration need not have those that are required otherwise. What each means is in
/// [`luau_documentation`].
fn luau_defaults(kind: &Kind) -> String {
    let prefix = type_prefix(kind);
    let mut out = format!("export type {prefix}Defaults = {{\n");
    for mut f in fields(&kind.params) {
        f.required = false;
        out += &format!("    {},\n", typed(&f));
    }
    let with = luau_resource(&prefix, "Defaults");
    out + &format!("}}\n\nexport type {prefix}With = {with}\n\n")
}

/// What declares a resource. In truth it is a table with `__call`, but luau-lsp completes parameters
/// only for a function.
fn luau_resource(prefix: &str, params: &str) -> String {
    format!(
        "((params: {prefix}{params}) -> {prefix}Handle) \
         & {{ with: (defaults: {prefix}Defaults) -> {prefix}With }}"
    )
}

/// The Luau name of a type in fact-rs.
fn fact_type(name: &str) -> String {
    format!("Facts{name}")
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
    let (types, root) = engine::fact_schemas();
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
        out += &format!("        {short}: {},\n", luau_resource(&prefix, "Params"));
    }
    out + "    },\n"
}

/// A type with these fields, each with its type and description.
fn luau_record(name: &str, fields: &[(&str, &str, &str)]) -> String {
    let mut out = format!("export type {name} = {{\n");
    for (field, kind, about) in fields {
        out += &comment("    ", about);
        out += &format!("    {field}: {kind},\n");
    }
    out + "}\n\n"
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
    out += &comment(
        "",
        "What failed, for `on_failure` of `caravel.try` and for the manifests in `[events]`.",
    );
    out += &luau_record("Failure", &engine::attempt::FAILURE);
    out += &luau_record("TryParams", &engine::attempt::PARAMS);
    for kind in every_kind(&core, modules) {
        out += &luau_table(&format!("{}Params", type_prefix(kind)), &kind.params);
        out += &luau_table(&format!("{}Handle", type_prefix(kind)), &kind.handle);
        out += &luau_defaults(kind);
    }
    out += "declare caravel: {\n";
    out += &luau_group("core", &core.iter().collect::<Vec<_>>(), |kind| {
        Some(format!("{BOOK}reference/{}/", kind.name.to_lowercase()))
    });
    for module in modules {
        let kinds = module.kinds();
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
    out += &comment("    ", engine::attempt::ABOUT);
    out += &format!("    try: {},\n", engine::attempt::TYPE);
    out += &comment(
        "    ",
        "What failed before this manifest, in one that `[events]` in `Caravel.toml` lists. `nil` if nothing\nfailed, and in all other manifests.",
    );
    out += "    failure: Failure?,\n";
    for (name, kind, about) in engine::data::FUNCTIONS {
        out += &comment("    ", about);
        out += &format!("    {name}: {kind},\n");
    }
    out + "}\n\n" + &luau_facts()
}

/// Descriptions of parameters in luau-lsp's documentation format. It does not take
/// them from the definitions' comments when completing keys inside `File{ ... }`.
pub fn luau_documentation(modules: &[Module]) -> String {
    let mut out = Map::new();
    let mut add = |name: String, about: &str| {
        out.insert(
            format!("@caravel/globaltype/{name}"),
            serde_json::json!({
                "documentation": about,
                "keys": {},
                "learn_more_link": "",
                "code_sample": "",
            }),
        );
    };
    for d in every_kind(&resources(), modules) {
        for f in fields(&d.params) {
            for table in ["Params", "Defaults"] {
                add(
                    format!("{}{table}.{}", type_prefix(d), f.name),
                    &f.description,
                );
            }
        }
    }
    for (name, _, about) in engine::attempt::PARAMS {
        add(format!("TryParams.{name}"), about);
    }
    format!("{:#}\n", Value::Object(out))
}

fn every_kind<'a>(core: &'a [Kind], modules: &'a [Module]) -> impl Iterator<Item = &'a Kind> {
    core.iter().chain(modules.iter().flat_map(Module::kinds))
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

fn facts_page() -> String {
    let (types, root) = engine::fact_schemas();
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
    let start = format!("{GENERATED}# {}\n\n", project::CONFIG_FILE);
    start + &keys(&project::config_schema())
}

/// The settings of a machine.
fn settings_page() -> String {
    let start = format!("{GENERATED}# Machine settings\n\n");
    start + &keys(&schema_with_defs::<config::Config>())
}

/// What a settings file is, its keys, and a section for each of its tables.
fn keys(file: &Value) -> String {
    let mut out = format!("{}\n\n{}", text(file), table("Key", fields(file), None));
    for (name, schema) in schema::sections(file) {
        out += &format!("## `[{name}]`\n\n{}\n\n", text(&schema));
        out += &table("Key", fields(&schema), None);
    }
    out
}

/// What a generated page of another program begins with.
pub struct Page {
    /// The example that writes it.
    pub generator: &'static str,
    pub title: &'static str,
    pub introduction: &'static str,
}

impl Page {
    fn start(&self) -> String {
        let generated = GENERATED.replace("gendocs", self.generator);
        format!("{generated}# {}\n\n{}\n\n", self.title, self.introduction)
    }
}

/// The commands of another program.
pub fn commands_page(page: &Page, mut root: clap::Command) -> String {
    root.build();
    let mut out = page.start();
    commands(&root, root.get_name(), &mut out);
    out
}

/// The settings of another program. The introduction is the description of `T`.
pub fn keys_page<T: schemars::JsonSchema>(page: &Page) -> String {
    format!(
        "{}\n\n{}",
        page.start().trim_end(),
        keys(&schema_with_defs::<T>())
    )
}

pub fn undocumented_commands(command: &clap::Command, path: &str) -> Vec<String> {
    let mut missing = vec![];
    unhelped(command, path, &mut missing);
    missing
}

pub fn undocumented_keys<T: schemars::JsonSchema>(name: &str) -> Vec<String> {
    keys_without_description(name, &schema_with_defs::<T>())
}

fn keys_without_description(name: &str, file: &Value) -> Vec<String> {
    let own = [(name.to_string(), file.clone())].into_iter();
    let tables = own.chain(schema::sections(file));
    let empty = tables.flat_map(|(table, schema)| {
        let empty = fields(&schema)
            .into_iter()
            .filter(|f| f.description.is_empty());
        let named = empty.map(move |f| format!("{table} field {}", f.name));
        named.collect::<Vec<_>>()
    });
    empty.collect()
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
    let status = resource::schema::<Status>();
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
         `--no-color` to print without colors. `--config FILE` uses that file for the \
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
    // Some do something themselves as well, such as `history`.
    let runs = visible.is_empty() || command.get_positionals().next().is_some();
    if runs {
        describe(command, path, out);
    } else if path.contains(' ') {
        // The introduction of the page describes the program itself.
        *out += &format!("## {path}\n\n{}.\n\n", about(command));
    }
    for sub in visible {
        commands(sub, &format!("{path} {}", sub.get_name()), out);
    }
}

/// The section of a command that can be run.
fn describe(command: &clap::Command, path: &str, out: &mut String) {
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

/// Where the public parts of `caravel-devkit` are, and what the skill for modules shows of each file.
const DEVKIT: [(&str, &[&str]); 4] = [
    (
        "resource.rs",
        &[
            "pub trait Resource",
            "pub struct Context",
            "// impl Context",
            "pub fn may_be_supplied",
            "pub fn need",
            "pub fn warn",
            "pub struct Change",
            "// impl Change",
            "pub fn new",
            "pub fn of",
            "pub struct Action",
            "pub struct Sensitive",
            "// impl Sensitive",
            "pub fn is_on",
            "pub fn hide",
            "pub struct ProjectPath",
        ],
    ),
    (
        "file.rs",
        &[
            "pub struct File",
            "// impl File",
            "pub fn at",
            "pub fn owner",
            "pub fn group",
            "pub fn mode",
            "pub fn validate",
            "pub fn check_parameters",
            "pub fn read",
            "pub fn read_bytes",
            "pub fn check",
            "pub fn check_permissions",
            "pub fn show_diff",
            "pub fn write",
            "pub fn remove",
        ],
    ),
    (
        "command.rs",
        &[
            "// Called as command::MINUTES, command::run and so on",
            "pub const MINUTES",
            "pub fn run",
            "pub fn run_ok",
            "pub fn run_with_input",
            "pub struct Output",
            "// impl Output",
            "pub fn code",
            "pub fn failure",
        ],
    ),
    ("common.rs", &["pub fn clean_command", "pub enum Ensure"]),
];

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

/// The skill for writing modules, with its marked sections made anew. `devkit` reads a file of that crate.
pub fn module_skill(
    skill: &str,
    devkit: impl Fn(&str) -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    let rust = |text: &str| {
        starter(text, "web", "Login", &guide_to_modules(true)).replace("FILE", "login")
    };
    let mut api = String::new();
    for (file, items) in DEVKIT {
        let source = devkit(file)?;
        api += &format!("// {file}\n");
        for item in items {
            if item.starts_with("//") {
                api += &format!("{item}\n\n");
                continue;
            }
            api += &signature(&source, item)
                .ok_or_else(|| anyhow::anyhow!("{file} of the devkit has no `{item}`"))?;
            api.push('\n');
        }
    }
    let (kit, _) = caravel_devkit::VERSION.rsplit_once('.').unwrap_or_default();
    let cargo = include_str!("cli/starter/Cargo.toml.txt").replace("KIT", kit);
    let sections = [
        (
            "luau",
            "lua,ignore",
            starter(
                include_str!("cli/starter/resource.cvl.txt"),
                "web",
                "Site",
                &guide_to_modules(false),
            ),
        ),
        ("cargo", "toml", rust(&cargo)),
        (
            "main",
            "rust",
            rust(include_str!("cli/starter/main.rs.txt")),
        ),
        (
            "rust",
            "rust",
            rust(include_str!("cli/starter/resource.rs.txt")),
        ),
        ("api", "rust", api),
    ];
    let mut skill = skill.to_string();
    for (name, language, text) in sections {
        let begin = format!("<!-- BEGIN GENERATED: {name} -->\n");
        let parts = skill
            .split_once(&begin)
            .and_then(|(before, rest)| Some((before, rest.split_once(END)?.1)));
        let (before, after) =
            parts.ok_or_else(|| anyhow::anyhow!("{MODULE_SKILL} has lost its section {name}"))?;
        // Four, as the text has examples with three.
        let text = text.trim_end();
        skill = format!("{before}{begin}````{language}\n{text}\n````\n{END}{after}");
    }
    Ok(skill)
}

/// An item in Rust source with its documentation: a type or trait as it is, and a function without its body.
fn signature(source: &str, item: &str) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let is_it = |line: &str| {
        let rest = line.trim_start().strip_prefix(item);
        rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    let at = lines.iter().position(|line| is_it(line))?;
    let is_above = |line: &&&str| {
        let line = line.trim_start();
        line.starts_with("///") || line.starts_with("#[")
    };
    let first = at - lines[..at].iter().rev().take_while(is_above).count();
    let indent = lines[at].len() - lines[at].trim_start().len();
    let end = format!("{}}}", " ".repeat(indent));
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate().skip(first) {
        let is_function = item.starts_with("pub fn");
        let ends_here = i >= at && (line.ends_with(';') || (is_function && line.ends_with('{')));
        let line = match is_function && ends_here {
            true => format!("{};", line.trim_end_matches([' ', '{', ';'])),
            false => line.to_string(),
        };
        out += line.get(indent..).unwrap_or_default();
        out.push('\n');
        // In a type, only the first line can end it early, as in `struct Action;`.
        if (ends_here && (is_function || i == at)) || (i > at && line == end) {
            break;
        }
    }
    Some(out)
}

/// Every generated file, as (path relative to the repository, contents). `skill` is
/// the current skill file, whose marked section is replaced.
pub fn generated(skill: &str) -> anyhow::Result<Vec<(String, String)>> {
    let docs = resources();
    let mut files = vec![];
    let mut sections = String::new();
    for d in &docs {
        let page = format!("{GENERATED}{}", markdown(d, &d.name, 1));
        let page = page.replace(
            "## Metaparameters\n\n",
            &format!("## Metaparameters\n\n{META}\n\n"),
        );
        files.push((
            format!("docs/src/reference/{}.md", d.name.to_lowercase()),
            page,
        ));
        sections += &markdown(d, &format!("caravel.core.{}", d.name), 3);
        sections.push('\n');
    }
    #[cfg(feature = "extras")]
    for kind in crate::module::Module::extras()?.kinds() {
        let page = format!(
            "{GENERATED}{}",
            markdown(kind, &format!("caravel.{}", kind.name), 1)
        );
        let meta = META.replace("../guide/", "../../guide/");
        let page = page.replace(
            "## Metaparameters\n\n",
            &format!("## Metaparameters\n\n{meta}\n\n"),
        );
        // In the repository of the extras, a page has the name of its resource.
        let page = crate::module::Module::extras()?
            .kinds()
            .iter()
            .fold(page, |page, other| {
                let (_, name) = other.name.split_once('.').unwrap_or_default();
                page.replace(
                    &format!("]({name}.md)"),
                    &format!("]({}.md)", name.to_lowercase()),
                )
            });
        files.push((format!("docs/src/{}.md", extras_page(kind)), page));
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
    missing.extend(keys_without_description(
        project::CONFIG_FILE,
        &project::config_schema(),
    ));
    missing.extend(undocumented_keys::<config::Config>("config.toml"));
    for (name, schema) in [
        ("report", schema_with_defs::<Report>()),
        ("report entry", schema_with_defs::<ResourceReport>()),
        ("report change", schema_with_defs::<Change>()),
        ("report summary", schema_with_defs::<Summary>()),
    ] {
        for f in fields(&schema) {
            if f.description.is_empty() {
                missing.push(format!("{name} field {}", f.name));
            }
        }
    }
    let (types, root) = engine::fact_schemas();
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
    }
    missing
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
