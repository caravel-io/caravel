//! The facts of a run: those of fact-rs, custom ones, and Caravel's own.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::config;
use crate::resource::schema;
use crate::schema::fields;

/// The facts for one or more runs.
pub struct Gathered {
    pub(super) collected: fact_rs::Collected,
    /// From a file, instead of this machine's.
    pub(super) saved: Option<Value>,
}

impl Gathered {
    /// The manifest that the agent of this host applies, if that says something here.
    pub fn manifest(&self) -> Option<PathBuf> {
        let here = || self.collected.facts.custom.get(OWN_FACTS);
        let own = self
            .saved
            .as_ref()
            .map_or_else(here, |saved| saved.get(OWN_FACTS))?;
        let manifest = PathBuf::from(own["manifest"].as_str()?);
        // An absolute path of another host says nothing here.
        (self.saved.is_none() || manifest.is_relative()).then_some(manifest)
    }

    /// The facts of another host, as it sent them to a server.
    pub fn sent(facts: Value) -> Result<Self> {
        let collected = as_facts(&facts)?;
        let saved = Some(facts);
        Ok(Self { collected, saved })
    }

    /// The short name of the host; empty if unknown.
    pub fn hostname(&self) -> String {
        // By name, so that this builds with any version of fact-rs.
        let facts = serde_json::to_value(&self.collected.facts).unwrap_or_default();
        let name = facts["network"]["hostname"].as_str();
        name.unwrap_or_default().to_string()
    }

    /// The operating system in a few words, such as `Debian 13`.
    pub(super) fn system(&self) -> Option<String> {
        let facts = serde_json::to_value(&self.collected.facts).unwrap_or_default();
        let name = facts["os"]["name"].as_str()?.replace(" GNU/Linux", "");
        let version = facts["os"]["version"].as_str().unwrap_or_default();
        Some(format!("{name} {version}").trim().to_string()).filter(|text| !text.is_empty())
    }
}

/// The facts of this machine: those of fact-rs, custom ones, and Caravel's own.
pub fn collect(dirs: &[PathBuf]) -> Result<fact_rs::Collected> {
    let mut collected = fact_rs::collect_with_custom(dirs);
    let own = serde_json::to_value(CaravelFacts {
        version: env!("CARGO_PKG_VERSION").into(),
        // What needs the settings says so itself. The facts are also for a report of the mistake in them.
        manifest: config::read().ok().and_then(|config| config.manifest),
    })?;
    if collected
        .facts
        .custom
        .insert(OWN_FACTS.into(), own)
        .is_some()
    {
        complain!(
            "{} the custom fact {OWN_FACTS} is ignored, as Caravel sets it itself",
            crate::output::warning()
        );
    }
    Ok(collected)
}

/// The name of Caravel's own facts.
pub const OWN_FACTS: &str = "caravel";

/// Caravel's own settings on this machine.
#[derive(Serialize, JsonSchema)]
pub struct CaravelFacts {
    /// Version of Caravel.
    version: String,
    /// What the agent is set to apply, from `config.toml`. Null if it has nothing to apply.
    manifest: Option<PathBuf>,
}

/// Collect facts, or read those saved in `file`, and print any warnings about them.
pub fn gather(dirs: &[PathBuf], file: Option<&Path>) -> Result<Gathered> {
    let (collected, saved) = match file {
        Some(file) => read_facts(file).map(|(collected, saved)| (collected, Some(saved)))?,
        None => (collect(dirs)?, None),
    };
    for warning in &collected.warnings {
        complain!("{} fact {warning}", crate::output::warning());
    }
    Ok(Gathered { collected, saved })
}

/// The types behind the built-in sections of `facts`, by their name in fact-rs, and
/// the schema of `facts` itself.
pub fn fact_schemas() -> (Map<String, Value>, Value) {
    let root = SchemaSettings::default()
        .into_generator()
        .into_root_schema_for::<fact_rs::Facts>()
        .to_value();
    let mut types = root["$defs"].as_object().cloned().unwrap_or_default();
    // Caravel's own, which look like the others.
    types.insert("Caravel".into(), schema::<CaravelFacts>());
    let mut root = root;
    root["properties"][OWN_FACTS] = json!({
        "$ref": "#/$defs/Caravel",
        "description": "Caravel itself.",
    });
    (types, root)
}

/// The facts that are tables with keys of their own, such as `interfaces`.
pub(super) fn fact_maps() -> HashSet<String> {
    let (types, root) = fact_schemas();
    let all = types.values().chain([&root]).flat_map(fields);
    all.filter(|f| f.schema["additionalProperties"].is_object())
        .map(|f| f.name)
        .collect()
}

/// Read a file made with `caravel facts --output json`.
fn read_facts(path: &Path) -> Result<(fact_rs::Collected, Value)> {
    let context = || {
        format!(
            "reading {}; make it with `caravel facts --output json`",
            path.display()
        )
    };
    let text = fs::read_to_string(path).with_context(context)?;
    let saved: Value = serde_json::from_str(&text).with_context(context)?;
    let collected = as_facts(&saved).with_context(context)?;
    Ok((collected, saved))
}

/// Facts that were saved as JSON, or sent.
fn as_facts(saved: &Value) -> Result<fact_rs::Collected> {
    let mut collected = fact_rs::Collected::default();
    collected.facts = serde_json::from_value(without_nulls(saved))?;
    Ok(collected)
}

/// `value` without its empty entries. A fact that is never empty now may be so in a file from
/// an older version.
fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Object(map) => map
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.clone(), without_nulls(v)))
            .collect::<Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}
