//! What editors get: Luau types, and the texts to show.

use serde_json::{Map, Value};

use super::{BOOK, choices, resources, typed, with_examples};
use crate::engine;
use crate::module::{Module, pages};
use crate::resource::Kind;
use crate::schema::{Field, fields, json_type};

/// A schema as a Luau type, ignoring whether it may be nil.
pub(super) fn luau_type(schema: &Value) -> String {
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

/// `text` as a Luau doc comment, which editors show on hover and completion.
fn comment(indent: &str, text: &str) -> String {
    text.lines()
        .map(|line| format!("{indent}--- {line}").trim_end().to_string() + "\n")
        .collect()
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
    // One with defaults has no `get`, as they are for what is managed.
    let with = luau_resource(&prefix, "Defaults", false);
    out + &format!("}}\n\nexport type {prefix}With = {with}\n\n")
}

/// The types of what `get` takes and returns, which has no methods.
fn luau_get(kind: &Kind) -> String {
    if kind.get.is_none() {
        return String::new();
    }
    let prefix = type_prefix(kind);
    let mut out = format!("export type {prefix}Get = {{\n");
    for f in kind.names() {
        out += &format!("    {},\n", typed(&f));
    }
    out += &format!("}}\n\nexport type {prefix}Found = {{\n");
    let found = fields(&kind.handle).into_iter();
    for f in found.filter(|f| f.name != "changed" && f.schema["x-action"] != true) {
        out += &comment("    ", &f.description);
        out += &format!("    {},\n", typed(&f));
    }
    out + "}\n\n"
}

/// What declares a resource. In truth it is a table with `__call`, but luau-lsp completes parameters
/// only for a function.
fn luau_resource(prefix: &str, params: &str, get: bool) -> String {
    let get = match get {
        true => format!(", get: (params: {prefix}Get) -> {prefix}Found"),
        false => String::new(),
    };
    format!(
        "((params: {prefix}{params}) -> {prefix}Handle) \
         & {{ with: (defaults: {prefix}Defaults) -> {prefix}With{get} }}"
    )
}

/// The Luau name of a type in fact-rs.
fn fact_type(name: &str) -> String {
    format!("Facts{name}")
}

/// Fields of a facts type. fact-rs writes for JSON, where Lua's `nil` is null.
pub(super) fn fact_fields(schema: &Value) -> Vec<Field> {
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
        out += &format!(
            "        {short}: {},\n",
            luau_resource(&prefix, "Params", kind.get.is_some())
        );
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
        out += &luau_get(kind);
    }
    // Without this, luau-lsp looks for the file by the rules of Luau, and says that there is none.
    out += &comment(
        "",
        "Run a file of the project, and return what it returns, as in `require(\"data/web\")`. It runs once, but a file in `data/` runs each time.",
    );
    out += "declare function require(name: string): any\n\n";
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
        "A value encrypted by `caravel secrets`. In a manifest, `unseal()` on what `require` returned opens it.",
    );
    out += "    secret: (value: string) -> any,\n";
    out += &comment(
        "    ",
        "Marks a value for `caravel secrets encrypt` or `caravel secrets edit` to encrypt.",
    );
    out += "    encrypt: (value: string) -> string,\n";
    out += &comment(
        "    ",
        "The key of a data file with secrets, for everyone who can read it. Written by `caravel secrets`; leave it as it is.",
    );
    out += "    unlock: (key: { key: string, hash: string }) -> (),\n";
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
