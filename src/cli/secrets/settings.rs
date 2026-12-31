//! Changes to `[secrets]` in `Caravel.toml` that leave everything else as it was.

use anyhow::{Context as _, Result, bail};
use toml_edit::{DocumentMut, Item, TableLike};

use crate::project::{CONFIG_FILE, with_tags};
use crate::secrets::Config;

/// The table `[secrets.<name>]`, made if it is not there.
fn table<'a>(document: &'a mut DocumentMut, name: &str) -> Result<&'a mut dyn TableLike> {
    let secrets = document
        .entry("secrets")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .context("[secrets] in Caravel.toml is not a table")?;
    let inline = !secrets.iter().any(|(_, item)| item.is_table()) && !secrets.is_empty();
    secrets
        .entry(name)
        .or_insert_with(|| match inline {
            // Beside `global = { ... }`, a header would not be allowed in every place.
            true => toml_edit::value(toml_edit::InlineTable::new()),
            false => toml_edit::table(),
        })
        .as_table_like_mut()
        .with_context(|| format!("[secrets.{name}] in Caravel.toml is not a table"))
}

/// `Caravel.toml` with a value in one of the tables, and everything else as it was.
pub fn with(text: &str, name: &str, key: &str, new: &toml::Value) -> Result<String> {
    let mut document: DocumentMut = text.parse()?;
    // With nothing but comments in it, they would all end up below the new table.
    let comments = match document.is_empty() {
        true => {
            document.set_trailing("");
            text
        }
        false => "",
    };
    let written: toml_edit::Value = new.to_string().parse()?;
    let table = table(&mut document, name)?;
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(value) => {
            let around = value.decor().clone();
            *value = written;
            *value.decor_mut() = around;
        }
        None => {
            table.insert(key, toml_edit::value(written));
        }
    }
    let mut after = document.to_string();
    if !comments.trim().is_empty() {
        after = format!("{}\n\n{after}", comments.trim_end());
    }
    checked(text, after, name, key, Some(new))
}

/// `Caravel.toml` without a key in one of the tables. Comments stay, also the one above it, as nobody can tell what it
/// is about.
pub fn without(text: &str, name: &str, key: &str) -> Result<String> {
    let document = toml_edit::Document::parse(text)?;
    let line = (document.get("secrets"))
        .and_then(|secrets| secrets.get(name))
        .and_then(Item::as_table)
        .and_then(|table| table.get_key_value(key))
        .and_then(|(key, value)| Some(key.span()?.start..value.span()?.end));
    let after = match line {
        Some(line) => {
            let start = text[..line.start].rfind('\n').map_or(0, |at| at + 1);
            let end = text[line.end..].find('\n');
            let end = end.map_or(text.len(), |at| line.end + at + 1);
            format!("{}{}", &text[..start], &text[end..])
        }
        None => {
            let mut document: DocumentMut = text.parse()?;
            table(&mut document, name)?.remove(key);
            document.to_string()
        }
    };
    checked(text, after, name, key, None)
}

/// The new text, if it says what the old one did apart from this one key. There are many ways to
/// write TOML, and a mistake here could give access to the wrong one.
fn checked(
    before: &str,
    after: String,
    name: &str,
    key: &str,
    new: Option<&toml::Value>,
) -> Result<String> {
    let empty = || toml::Value::Table(toml::Table::new());
    let mut wanted: toml::Table = toml::from_str(before)?;
    let keys = (wanted.entry("secrets").or_insert_with(empty))
        .as_table_mut()
        .map(|secrets| secrets.entry(name).or_insert_with(empty))
        .and_then(toml::Value::as_table_mut);
    if let Some(keys) = keys {
        match new {
            Some(new) => keys.insert(key.to_string(), new.clone()),
            None => keys.remove(key),
        };
    }
    let is: Option<toml::Table> = toml::from_str(&after).ok();
    if is.as_ref() != Some(&wanted) {
        bail!(
            "cannot change [secrets.{name}] in {CONFIG_FILE} the way it is written; edit it by hand"
        );
    }
    Ok(after)
}

/// What a `Caravel.toml` says about secrets.
pub fn config_in(text: &str) -> Result<Config> {
    let mut table: toml::Table = toml::from_str(text)?;
    let secrets = match table.remove("secrets") {
        Some(secrets) => secrets.try_into()?,
        None => Config::default(),
    };
    let tags = table.remove("tags").map(toml::Value::try_into);
    with_tags(secrets, tags.transpose()?.unwrap_or_default())
}
