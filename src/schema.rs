//! Reading the JSON schemas that describe parameters, handles and settings. They come from the Rust types and
//! their comments, or from a module.

use serde_json::{Map, Value};

/// One property of an object schema.
pub struct Field {
    pub name: String,
    pub schema: Value,
    pub description: String,
    pub required: bool,
}

impl Field {
    /// A metaparameter, rather than one about the resource itself.
    pub fn meta(&self) -> bool {
        self.schema["x-meta"] == true
    }
}

/// What a schema says about itself.
pub fn text(schema: &Value) -> String {
    schema["description"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The properties of an object schema, required ones first and metaparameters last.
pub fn fields(schema: &Value) -> Vec<Field> {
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

/// The tables of a settings file, in the order of its keys, such as `web` and `web.oidc`, each with its own schema.
pub fn sections(file: &Value) -> Vec<(String, Value)> {
    fn collect(file: &Value, table: &Value, above: &str, found: &mut Vec<(String, Value)>) {
        for (name, key) in table["properties"].as_object().into_iter().flatten() {
            let options = key["anyOf"].as_array().into_iter().flatten();
            let schemas = options.chain([key, &key["additionalProperties"]]);
            let mut names = schemas.filter_map(|s| s["$ref"].as_str()?.strip_prefix("#/$defs/"));
            let Some(section) = names.next().map(|name| &file["$defs"][name]) else {
                continue;
            };
            if section["properties"].is_object() {
                let name = format!("{above}{name}");
                found.push((name.clone(), section.clone()));
                collect(file, section, &format!("{name}."), found);
            }
        }
    }
    let mut found = vec![];
    collect(file, file, "", &mut found);
    found
}

/// Each key with a default that its description names in backticks, as (`web.port`, `9141`).
pub fn stated_defaults(file: &Value) -> Vec<(String, String)> {
    let tables = [(String::new(), file.clone())].into_iter();
    let mut found = vec![];
    for (table, schema) in tables.chain(sections(file)) {
        for field in fields(&schema) {
            let words: Vec<&str> = field.description.split_whitespace().collect();
            let description = words.join(" ");
            let stated = description.split_once("Defaults to `");
            if let Some((default, _)) = stated.and_then(|(_, rest)| rest.split_once('`')) {
                let name = match table.is_empty() {
                    true => field.name,
                    false => format!("{table}.{}", field.name),
                };
                found.push((name, default.to_string()));
            }
        }
    }
    found
}

/// The allowed strings of an enum schema.
pub fn choices(schema: &Value) -> Vec<String> {
    let text = |v: &Value| v.as_str().map(str::to_string);
    if let Some(values) = schema["enum"].as_array() {
        return values.iter().filter_map(text).collect();
    }
    // A documented variant appears as its own `const`.
    ["oneOf", "anyOf"]
        .iter()
        .filter_map(|k| schema[*k].as_array())
        .flatten()
        .flat_map(|s| {
            let mut found = choices(s);
            found.extend(text(&s["const"]));
            found
        })
        .collect()
}

/// The type of a schema apart from null: `"object"` for `["object", "null"]`.
pub fn json_type(schema: &Value) -> Option<&str> {
    let kind = match &schema["type"] {
        Value::Array(kinds) => kinds.iter().find(|k| *k != "null"),
        kind => Some(kind),
    };
    kind.and_then(Value::as_str)
}
