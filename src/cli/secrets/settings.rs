//! Changes to `secrets.toml` that leave everything else as it was.

use anyhow::{Context as _, Result, bail};
use toml_edit::{DocumentMut, Item, TableLike};

use crate::secrets::{NEW_SECRETS_FILE, SECRETS_FILE};

/// The table `[<name>]`, made if it is not there.
fn table<'a>(document: &'a mut DocumentMut, name: &str) -> Result<&'a mut dyn TableLike> {
    (document.entry(name).or_insert_with(toml_edit::table))
        .as_table_like_mut()
        .with_context(|| format!("[{name}] in {SECRETS_FILE} is not a table"))
}

/// `secrets.toml` with a value in one of the tables, and everything else as it was.
pub fn with(text: &str, name: &str, key: &str, new: &toml::Value) -> Result<String> {
    let text = if text.trim().is_empty() {
        NEW_SECRETS_FILE
    } else {
        text
    };
    let mut document: DocumentMut = text.parse()?;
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
    let after = document.to_string();
    checked(text, after, name, key, Some(new))
}

/// `secrets.toml` without a key in one of the tables. Comments stay, also the one above it, as nobody can tell what it
/// is about.
pub fn without(text: &str, name: &str, key: &str) -> Result<String> {
    let document = toml_edit::Document::parse(text)?;
    let line = (document.get(name))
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
    let keys = wanted.entry(name).or_insert_with(empty).as_table_mut();
    if let Some(keys) = keys {
        match new {
            Some(new) => keys.insert(key.to_string(), new.clone()),
            None => keys.remove(key),
        };
    }
    let is: Option<toml::Table> = toml::from_str(&after).ok();
    if is.as_ref() != Some(&wanted) {
        bail!("cannot change [{name}] in {SECRETS_FILE} the way it is written; edit it by hand");
    }
    Ok(after)
}
