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
