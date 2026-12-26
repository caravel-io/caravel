//! `caravel facts`: show what manifests will see in `facts`.

use anyhow::{Result, bail};
use clap::{Args, ValueEnum};
use serde_json::Value;

use super::FactsDir;
use crate::output;

pub const ABOUT: &str = "Show the facts manifests can read, all of them or one";

pub const HELP: &str = r#"Show the facts manifests can read, all of them or one.

  caravel facts                 everything
  caravel facts os              one section
  caravel facts os.id           one value
  caravel facts pp_role         a custom fact

USING FACTS IN A MANIFEST

  The `facts` table has the same names that this command shows:

    if facts.os.id == "debian" then
      caravel.core.Package{ name = "nginx" }
    end

  A misspelled name inside a built-in section, such as `facts.os.idd`, is an error.
  A top-level name that does not exist reads as nil, as it may be a custom fact
  that only some hosts have.

CUSTOM FACTS

  Put files in /etc/caravel/facts.d. A YAML or JSON file holds names and values:

    # /etc/caravel/facts.d/role.yaml
    pp_role: web

  Manifests then read `facts.pp_role`.

  An executable file of any other kind is run and must print YAML or JSON:

    #!/bin/sh
    echo "rack: $(cat /etc/rack)"

  - Programs get 10 seconds, run on every collection and must not change anything.
  - Files that someone other than root or you could change are skipped.
  - Built-in names such as `os` cannot be replaced.
  - Do not put secrets in facts: they end up in run reports.

  To try facts without root, use your own directory:

    caravel facts --facts-dir ./facts.d

  Repeat --facts-dir to use several directories; later ones override earlier ones.
  The default directory is then only read if you name it too."#;

#[derive(Clone, Copy, ValueEnum)]
pub enum Output {
    Text,
    Json,
}

#[derive(Args)]
pub struct Command {
    /// A fact to show, such as `os.id`; all facts if omitted
    name: Option<String>,
    /// How to print
    #[arg(long, value_enum, env = "CARAVEL_OUTPUT", default_value = "text")]
    output: Output,
    #[command(flatten)]
    facts: FactsDir,
}

pub fn run(command: Command) -> Result<bool> {
    let collected = fact_rs::collect_with_custom(&command.facts.facts_dirs);
    let all = serde_json::to_value(&collected.facts)?;
    let found = match &command.name {
        None => Some(&all),
        Some(name) => find(&all, name),
    };
    // Asked for one fact, only say what went wrong with its section. If there is no such
    // fact, a custom fact file that was skipped (named by its path) may be why.
    let section = command.name.as_deref().and_then(|n| n.split('.').next());
    for warning in &collected.warnings {
        if section.is_none_or(|s| warning.fact.split('.').next() == Some(s))
            || (found.is_none() && warning.fact.contains('/'))
        {
            complain!("warning: {warning}");
        }
    }
    let Some(value) = found else {
        bail!(
            "no fact named {:?}",
            command.name.as_deref().unwrap_or_default()
        );
    };
    match command.output {
        Output::Json => {
            output::data(format!("{}\n", serde_json::to_string_pretty(value)?).as_bytes())?
        }
        Output::Text => output::data(text(value, 0).as_bytes())?,
    }
    Ok(true)
}

/// Look up a dotted name. A key may itself contain dots (an interface such as
/// `eth0.100`), so the whole remainder is tried before splitting it.
fn find<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    let object = value.as_object()?;
    if let Some(found) = object.get(name) {
        return Some(found);
    }
    name.match_indices('.')
        .find_map(|(i, _)| find(object.get(&name[..i])?, &name[i + 1..]))
}

/// A lone value prints bare, for use in scripts; tables print as indented lines.
fn text(value: &Value, depth: usize) -> String {
    let scalar = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let entries: Vec<(String, &Value)> = match value {
        Value::Object(map) => map.iter().map(|(k, v)| (format!("{k}:"), v)).collect(),
        Value::Array(list) => list.iter().map(|v| ("-".to_string(), v)).collect(),
        other => return format!("{}\n", scalar(other)),
    };
    let indent = "  ".repeat(depth);
    let mut out = String::new();
    for (label, child) in entries {
        match child {
            Value::Object(m) if !m.is_empty() => {
                out += &format!("{indent}{label}\n{}", text(child, depth + 1));
            }
            Value::Array(a) if !a.is_empty() => {
                out += &format!("{indent}{label}\n{}", text(child, depth + 1));
            }
            other => out += &format!("{indent}{label} {}\n", scalar(other)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_dotted_names_including_keys_with_dots() {
        let facts =
            json!({ "os": { "id": "debian" }, "interfaces": { "eth0.100": { "mtu": 1500 } } });
        assert_eq!(find(&facts, "os.id"), Some(&json!("debian")));
        assert_eq!(find(&facts, "interfaces.eth0.100.mtu"), Some(&json!(1500)));
        assert_eq!(find(&facts, "os.nope"), None);
    }

    #[test]
    fn text_output() {
        assert_eq!(text(&json!("web"), 0), "web\n");
        assert_eq!(
            text(&json!({ "a": { "b": 1 }, "c": [], "d": null }), 0),
            "a:\n  b: 1\nc: []\nd: null\n"
        );
    }
}
