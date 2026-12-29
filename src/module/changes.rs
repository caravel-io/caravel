//! What another version of a module means for those who use it: which resources, parameters, properties and methods are new,
//! different or gone. It goes by their descriptions, so it says nothing about what a resource does.

use super::Module;
use crate::docs::type_name;
use crate::resource::Kind;
use crate::schema::{Field, fields};

/// One line for each change.
pub fn between(old: &Module, new: &Module) -> Vec<String> {
    let (old, new) = (old.kinds(), new.kinds());
    let find = |kinds: &[&Kind], name: &str| kinds.iter().position(|k| k.name == name);
    let mut lines = vec![];
    for kind in &old {
        match find(&new, &kind.name) {
            Some(n) => of_resource(kind, new[n], &mut lines),
            None => lines.push(format!("{} is gone", kind.name)),
        }
    }
    let added = new.iter().filter(|kind| find(&old, &kind.name).is_none());
    lines.extend(added.map(|kind| format!("{} is new", kind.name)));
    lines
}

fn of_resource(old: &Kind, new: &Kind, lines: &mut Vec<String>) {
    let name = &new.name;
    of_fields(name, "parameter", &old.params, &new.params, lines);
    of_fields(name, "property", &old.handle, &new.handle, lines);
    for method in old.actions.iter().filter(|m| !new.actions.contains(m)) {
        lines.push(format!("{name}: the method {method} is gone"));
    }
    for method in new.actions.iter().filter(|m| !old.actions.contains(m)) {
        lines.push(format!("{name}: the method {method} is new"));
    }
}

fn of_fields(
    name: &str,
    what: &str,
    old: &serde_json::Value,
    new: &serde_json::Value,
    lines: &mut Vec<String>,
) {
    // Whether a property is always there says nothing that a manifest has to set.
    let must = |field: &Field| what == "parameter" && field.required;
    let (old, new) = (fields(old), fields(new));
    for field in &old {
        let about = format!("{name}: the {what} {}", field.name);
        let Some(now) = new.iter().find(|f| f.name == field.name) else {
            lines.push(format!("{about} is gone"));
            continue;
        };
        let (before, after) = (type_name(&field.schema), type_name(&now.schema));
        if before != after {
            lines.push(format!("{about} is {after}, and was {before}"));
        }
        match (must(field), must(now)) {
            (false, true) => lines.push(format!("{about} is now required")),
            (true, false) => lines.push(format!("{about} is now optional")),
            _ => {}
        }
    }
    for field in &new {
        if old.iter().all(|f| f.name != field.name) {
            let kind = type_name(&field.schema);
            let required = if must(field) { ", and required" } else { "" };
            let field = &field.name;
            lines.push(format!(
                "{name}: the {what} {field} is new ({kind}){required}"
            ));
        }
    }
}
