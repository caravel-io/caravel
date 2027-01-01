//! What manifests have for data: `caravel.json`, `caravel.yaml`, `caravel.toml`, `caravel.base64`,
//! `caravel.sha256`, `caravel.read` and `caravel.merge`.
//!
//! What is made from a secret is a secret too. Otherwise, a password would no longer be recognized
//! once it is in base64, or has a quote that JSON writes as `\"`.

use std::cell::RefCell;
use std::fmt::Write as _;
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use mlua::{Lua, LuaSerdeExt as _, MultiValue, Table, Value as LuaValue};
use serde_json::{Map, Number, Value};

use super::handle::is_handle;
use super::lua_env::lua_error;
use super::run::{Run, caller};
use super::sealed::{add_unseal, refuse, text as text_of};
use super::to_lua;
use crate::config;
use crate::project::inside;
use crate::report::Certain;
use crate::resource::{UNKNOWN, common::sha256_hex};
use crate::secrets::{MASK, Session};

/// A table inside itself would otherwise never end.
pub(super) const MAX_DEPTH: usize = 100;

/// The names under `caravel`, with their type and description for editors.
pub const FUNCTIONS: [(&str, &str, &str); 7] = [
    (
        "json",
        "{ encode: (value: any) -> string, decode: (text: string) -> any }",
        "Turn a table into JSON, and JSON into a table.",
    ),
    (
        "yaml",
        "{ encode: (value: any) -> string, decode: (text: string) -> any }",
        "Turn a table into YAML, and YAML into a table.",
    ),
    (
        "toml",
        "{ encode: (value: any) -> string, decode: (text: string) -> any }",
        "Turn a table into TOML, and TOML into a table.",
    ),
    (
        "base64",
        "{ encode: (text: string) -> string, decode: (text: string) -> string }",
        "Encode text in base64, and decode it. This hides nothing: for that, see `caravel secrets`.",
    ),
    (
        "sha256",
        "(text: string) -> string",
        "The SHA-256 checksum of a text, in hexadecimal.",
    ),
    (
        "read",
        "(path: string) -> string",
        "The text of a file in the project. In a module, the path starts at the module's folder.",
    ),
    (
        "merge",
        "(...any) -> any",
        "A new table with everything in the given ones. A later one wins. Tables in them are merged\n\
         too, but lists are replaced. A `nil` is skipped.",
    ),
];

type Decode = fn(&str) -> Result<Value>;
type Encode = fn(&Value) -> Result<String>;

pub(super) fn add_data_functions(
    lua: &Lua,
    caravel: &Table,
    run: &Rc<RefCell<Run>>,
) -> mlua::Result<()> {
    let secrets = &run.borrow().ctx.secrets;
    let validating = !run.borrow().purpose.reads_secrets();
    let formats: [(&str, Decode, Encode); 3] = [
        ("json", read_json, write_json),
        ("yaml", read_yaml, write_yaml),
        ("toml", read_toml, write_toml),
    ];
    for (name, decode, encode) in formats {
        let table = lua.create_table()?;
        let session = Rc::clone(secrets);
        let read = move |lua: &Lua, text: LuaValue| {
            let text = text_of(lua, text)?.to_str()?.to_string();
            if validating && text.contains(MASK) {
                return unread(lua).map(LuaValue::Table);
            }
            let value = decoded(&session, name, decode, &text).map_err(lua_error)?;
            to_lua(lua, &value)
        };
        table.set("decode", lua.create_function(read)?)?;
        let session = Rc::clone(secrets);
        let write = move |lua: &Lua, value: LuaValue| {
            let what = || format!("caravel.{name}.encode");
            let text = encoded(lua, &session, encode, &value).with_context(what);
            text.map_err(lua_error)
        };
        table.set("encode", lua.create_function(write)?)?;
        caravel.set(name, table)?;
    }

    let base64 = lua.create_table()?;
    let session = Rc::clone(secrets);
    let encode = move |lua: &Lua, text: LuaValue| {
        let text = text_of(lua, text)?;
        let out = BASE64_STANDARD.encode(text.as_bytes());
        Ok(derived(&session, &text.to_string_lossy(), out))
    };
    base64.set("encode", lua.create_function(encode)?)?;
    let session = Rc::clone(secrets);
    let decode = move |lua: &Lua, text: LuaValue| {
        let text = text_of(lua, text)?.to_str()?.to_string();
        if validating && text.contains(MASK) {
            return lua.create_string(MASK);
        }
        // Often in lines, as from the program `base64`.
        let plain: String = text.split_whitespace().collect();
        let bytes = BASE64_STANDARD.decode(plain);
        let bytes = bytes.map_err(|_| mlua::Error::runtime("this is not valid base64"))?;
        derived(&session, &text, String::from_utf8_lossy(&bytes).into());
        lua.create_string(bytes)
    };
    base64.set("decode", lua.create_function(decode)?)?;
    caravel.set("base64", base64)?;

    let session = Rc::clone(secrets);
    let sha256 = move |lua: &Lua, text: LuaValue| {
        let text = text_of(lua, text)?;
        let out = sha256_hex(&text.as_bytes());
        Ok(derived(&session, &text.to_string_lossy(), out))
    };
    caravel.set("sha256", lua.create_function(sha256)?)?;

    let bases = Rc::clone(&run.borrow().bases);
    let loose = run.borrow().loose.then(|| Rc::clone(&run.borrow().unknown));
    let read = move |lua: &Lua, path: String| {
        let at = caller(lua);
        let base = bases.of(&at);
        let missing = matches!(base.join(&path).try_exists(), Ok(false));
        if let Some(unknown) = loose.as_ref().filter(|_| missing) {
            if !bases.puts_together(&at, &path) {
                let message =
                    format!("caravel.read({path:?}): there is no such file in the project");
                return Err(lua_error(Certain::about(&path, message)));
            }
            unknown.set(true);
            return Ok(UNKNOWN.to_string());
        }
        read_file(base, &path).map_err(lua_error)
    };
    caravel.set("read", lua.create_function(read)?)?;

    let merge = |lua: &Lua, all: MultiValue| {
        let merged = lua.create_table()?;
        for (n, value) in all.into_iter().enumerate() {
            if value.is_nil() {
                continue;
            }
            if !value.is_table() {
                refuse(&value, "").map_err(lua_error)?;
            }
            let LuaValue::Table(table) = value else {
                let kind = match &value {
                    LuaValue::Integer(_) => "number",
                    other => other.type_name(),
                };
                let n = n + 1;
                return Err(mlua::Error::runtime(format!(
                    "caravel.merge takes tables, but number {n} is a {kind}"
                )));
            };
            if table == unread(lua)? || table == unknown(lua)? {
                return Ok(table);
            }
            if is_handle(&table) {
                return Err(mlua::Error::runtime(format!(
                    "caravel.merge: number {} is what a declaration returned; say which properties to use",
                    n + 1
                )));
            }
            merge_into(lua, &merged, &table, 0)?;
        }
        add_unseal(lua, &merged)?;
        Ok(merged)
    };
    caravel.set("merge", lua.create_function(merge)?)
}

/// `out`, noted as a secret if `from` holds one.
fn derived(secrets: &Session, from: &str, out: String) -> String {
    if secrets.contains_secret(from) {
        secrets.also_secret(&out);
    }
    out
}

/// Stands for what is in a file that `caravel validate` cannot read: a secret document, or one for another host. Everything
/// in it is the same again, and it has the text that it is made with.
const UNREAD: &str = r#"
local shown = ...
local unread = {}
local function same() return unread end
local function text() return shown end
return setmetatable(unread, {
  __index = same, __call = same, __newindex = function() end, __tostring = text, __len = function() return 0 end,
  __concat = function(a, b) return tostring(a) .. tostring(b) end,
  __unm = same, __add = same, __sub = same, __mul = same, __div = same, __idiv = same, __mod = same, __pow = same,
})
"#;

/// The one for secrets.
fn unread(lua: &Lua) -> mlua::Result<Table> {
    stand_in(lua, MASK)
}

/// The one for files of other hosts.
pub(super) fn unknown(lua: &Lua) -> mlua::Result<Table> {
    stand_in(lua, UNKNOWN)
}

fn stand_in(lua: &Lua, text: &str) -> mlua::Result<Table> {
    let key = format!("caravel.stands_for{text}");
    if let Some(known) = lua.named_registry_value::<Option<Table>>(&key)? {
        return Ok(known);
    }
    let made: Table = lua.load(UNREAD).set_name("=caravel").call(text)?;
    lua.set_named_registry_value(&key, &made)?;
    Ok(made)
}

/// The parameters with text for what stands for a secret, and whether they have such a text at all, or one
/// that stands for a property that is not known.
pub(super) fn with_unread(
    lua: &Lua,
    value: LuaValue,
    depth: usize,
) -> mlua::Result<(LuaValue, bool)> {
    match &value {
        LuaValue::String(text) => {
            let text = text.to_string_lossy();
            let found = text.contains(MASK) || text.contains(UNKNOWN);
            Ok((value, found))
        }
        LuaValue::Table(table) if *table == unread(lua)? => {
            Ok((LuaValue::String(lua.create_string(MASK)?), true))
        }
        LuaValue::Table(table) if *table == unknown(lua)? => {
            Ok((LuaValue::String(lua.create_string(UNKNOWN)?), true))
        }
        LuaValue::Table(table) if depth < MAX_DEPTH => {
            let copy = lua.create_table()?;
            let mut any = false;
            for pair in table.pairs::<LuaValue, LuaValue>() {
                let (key, value) = pair?;
                let (value, found) = with_unread(lua, value, depth + 1)?;
                any |= found;
                copy.raw_set(key, value)?;
            }
            copy.set_metatable(table.metatable())?;
            Ok(if any {
                (LuaValue::Table(copy), true)
            } else {
                (value, false)
            })
        }
        _ => Ok((value, false)),
    }
}

fn decoded(secrets: &Session, name: &str, decode: Decode, text: &str) -> Result<Value> {
    let secret = secrets.contains_secret(text);
    let value = decode(text).map_err(|e| match secret {
        // The message may show a part of it.
        true => anyhow::anyhow!("this is not valid {}", name.to_uppercase()),
        false => e.context(format!("this is not valid {}", name.to_uppercase())),
    })?;
    check_lists(&value)?;
    if secret {
        each_text(&value, false, &|text| secrets.also_secret(text));
    }
    Ok(value)
}

fn encoded(lua: &Lua, secrets: &Session, encode: Encode, value: &LuaValue) -> Result<String> {
    refuse(value, "")?;
    let value = from_lua(lua, value, "", 0)?;
    let text = encode(&value)?;
    let secret = std::cell::Cell::new(false);
    each_text(&value, true, &|part| {
        if secrets.contains_secret(part) {
            secret.set(true);
            // As it is in the text, if that is not the same.
            let written = Value::from(part).to_string();
            let written = written.trim_matches('"');
            if written != part {
                secrets.also_secret(written);
            }
        }
    });
    if secret.get() {
        secrets.also_secret(&text);
    }
    Ok(text)
}

/// Every text and number in `value`, and with `keys`, the names too.
fn each_text(value: &Value, keys: bool, each: &dyn Fn(&str)) {
    match value {
        Value::String(text) => each(text),
        // A PIN or an account number.
        Value::Number(number) => each(&number.to_string()),
        Value::Array(list) => list.iter().for_each(|v| each_text(v, keys, each)),
        Value::Object(map) => map.iter().for_each(|(key, v)| {
            if keys {
                each(key);
            }
            each_text(v, keys, each);
        }),
        _ => {}
    }
}

fn read_file(base: &Path, path: &str) -> Result<String> {
    let name = Path::new(path);
    if name.is_absolute() {
        bail!(
            "caravel.read({path:?}): this reads files of the project; for what is on the machine, \
             use a fact"
        );
    }
    if name.extension().is_some_and(|e| e == "age") {
        bail!("caravel.read({path:?}): use it as the `source` of a File, which decrypts it");
    }
    let what = || format!("caravel.read({path:?})");
    let file = inside(base, name).with_context(what)?;
    config::read_code(&file).with_context(what)
}

/// Copy `from` into `into`, and tables in it as well, so that neither is changed later through
/// the other.
fn merge_into(lua: &Lua, into: &Table, from: &Table, depth: usize) -> mlua::Result<()> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::runtime(
            "caravel.merge: a table holds itself, or is too deep",
        ));
    }
    for pair in from.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair?;
        let LuaValue::Table(new) = &value else {
            into.raw_set(key, value)?;
            continue;
        };
        if is_handle(new) {
            return Err(mlua::Error::runtime(format!(
                "caravel.merge: `{}` is what a declaration returned; say which properties to use",
                key.to_string()?
            )));
        }
        let is_list = |t: &Table| t.raw_len() > 0 || is_empty_list(lua, t);
        let old = into.raw_get::<Option<Table>>(key.clone()).ok().flatten();
        let target = match old.filter(|old| !is_list(old) && !is_list(new)) {
            Some(old) => old,
            None => {
                let copy = lua.create_table()?;
                if is_empty_list(lua, new) {
                    copy.set_metatable(Some(lua.array_metatable()))?;
                }
                into.raw_set(key, &copy)?;
                copy
            }
        };
        merge_into(lua, &target, new, depth + 1)?;
    }
    Ok(())
}

/// Lua has one empty table. One that was decoded remembers that it is a list.
fn is_empty_list(lua: &Lua, table: &Table) -> bool {
    table.raw_len() == 0
        && table
            .metatable()
            .is_some_and(|m| m == lua.array_metatable())
}

/// A table as data, with keys in order, so that the same table always gives the same text.
fn from_lua(lua: &Lua, value: &LuaValue, at: &str, depth: usize) -> Result<Value> {
    let place = || match at {
        "" => "the value".to_string(),
        at => format!("`{}`", at.trim_start_matches('.')),
    };
    if depth > MAX_DEPTH {
        bail!("a table holds itself, or is too deep");
    }
    Ok(match value {
        LuaValue::Boolean(b) => (*b).into(),
        LuaValue::Integer(n) => (*n).into(),
        LuaValue::Number(n) => {
            // Every number in Luau has a fraction, and 80 is not 80.0.
            let whole = n.fract() == 0.0 && n.abs() < 9e15;
            let number = match whole {
                true => Some(Number::from(*n as i64)),
                false => Number::from_f64(*n),
            };
            number
                .with_context(|| format!("{} is not a number that can be written", place()))?
                .into()
        }
        LuaValue::String(text) => match text.to_str() {
            Ok(text) => Value::from(&*text),
            Err(_) => bail!("{} is not text in UTF-8", place()),
        },
        LuaValue::Table(table) if is_handle(table) => {
            bail!(
                "{} is what a declaration returned; say which properties to write",
                place()
            )
        }
        LuaValue::Table(table) if is_empty_list(lua, table) => Value::Array(vec![]),
        LuaValue::Table(table) => {
            let length = table.raw_len();
            let mut pairs = vec![];
            for pair in table.pairs::<LuaValue, LuaValue>() {
                pairs.push(pair?);
            }
            if length > 0 {
                if pairs.len() != length {
                    bail!("{} is a list, but has names or gaps too", place());
                }
                let items = (1..=length).map(|n| {
                    let item = table.raw_get(n)?;
                    from_lua(lua, &item, &format!("{at}[{n}]"), depth + 1)
                });
                return Ok(Value::Array(items.collect::<Result<_>>()?));
            }
            let mut entries = vec![];
            for (key, item) in &pairs {
                let LuaValue::String(key) = key else {
                    bail!("{} has a key that is not text", place());
                };
                let key = key.to_string_lossy();
                entries.push((
                    key.clone(),
                    from_lua(lua, item, &format!("{at}.{key}"), depth + 1)?,
                ));
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().collect())
        }
        other => bail!("{} is a {}", place(), other.type_name()),
    })
}

/// `null` is `nil` in Lua, which a table leaves out. In a list, that would move what follows.
fn check_lists(value: &Value) -> Result<()> {
    match value {
        Value::Array(list) if list.contains(&Value::Null) => {
            bail!("a list with null in it cannot be a table in Lua")
        }
        Value::Array(list) => list.iter().try_for_each(check_lists),
        Value::Object(map) => map.values().try_for_each(check_lists),
        _ => Ok(()),
    }
}

// --- formats -----------------------------------------------------------------

fn read_json(text: &str) -> Result<Value> {
    Ok(serde_json::from_str(text)?)
}

fn write_json(value: &Value) -> Result<String> {
    Ok(format!("{value:#}\n"))
}

fn read_yaml(text: &str) -> Result<Value> {
    Ok(serde_saphyr::from_str(text)?)
}

fn read_toml(text: &str) -> Result<Value> {
    fn plain(value: toml::Value) -> Value {
        match value {
            toml::Value::String(text) => text.into(),
            toml::Value::Integer(n) => n.into(),
            toml::Value::Float(n) => n.into(),
            toml::Value::Boolean(b) => b.into(),
            toml::Value::Datetime(time) => time.to_string().into(),
            toml::Value::Array(list) => list.into_iter().map(plain).collect(),
            toml::Value::Table(table) => object(table),
        }
    }
    fn object(table: toml::Table) -> Value {
        let entries = table.into_iter().map(|(k, v)| (k, plain(v)));
        Value::Object(entries.collect::<Map<_, _>>())
    }
    Ok(object(toml::from_str(text)?))
}

fn write_toml(value: &Value) -> Result<String> {
    if !value.is_object() {
        bail!("TOML needs a table with names");
    }
    Ok(toml::to_string_pretty(value)?)
}

/// Every text that some program could take for something else is in quotes: `no` is false to many
/// of them, and `0755` a number.
fn write_yaml(value: &Value) -> Result<String> {
    let mut out = String::new();
    match value {
        Value::Object(map) if !map.is_empty() => yaml_lines(&mut out, value, 0)?,
        Value::Array(list) if !list.is_empty() => yaml_lines(&mut out, value, 0)?,
        _ => writeln!(out, "{}", yaml_word(value))?,
    }
    Ok(out)
}

fn yaml_lines(out: &mut String, value: &Value, indent: usize) -> std::fmt::Result {
    let nested = |value: &Value| match value {
        Value::Object(map) => !map.is_empty(),
        Value::Array(list) => !list.is_empty(),
        _ => false,
    };
    // The first line of something in a list goes after its dash.
    let start = |out: &mut String, first: bool| {
        if !first || !out.ends_with("- ") {
            out.extend(std::iter::repeat_n(' ', indent));
        }
    };
    match value {
        Value::Object(map) => {
            for (n, (key, item)) in map.iter().enumerate() {
                start(out, n == 0);
                write!(out, "{}:", yaml_word(&Value::from(key.as_str())))?;
                if nested(item) {
                    out.push('\n');
                    yaml_lines(out, item, indent + 2)?;
                } else {
                    writeln!(out, " {}", yaml_word(item))?;
                }
            }
        }
        Value::Array(list) => {
            for (n, item) in list.iter().enumerate() {
                start(out, n == 0);
                out.push_str("- ");
                if nested(item) {
                    yaml_lines(out, item, indent + 2)?;
                } else {
                    writeln!(out, "{}", yaml_word(item))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn yaml_word(value: &Value) -> String {
    const WORDS: [&str; 9] = ["y", "n", "yes", "no", "on", "off", "true", "false", "null"];
    if let Value::String(text) = value {
        let plain = text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
            && !text.ends_with(' ')
            && (text.chars()).all(|c| c.is_ascii_alphanumeric() || "_-./@ ".contains(c))
            && !WORDS.contains(&text.to_ascii_lowercase().as_str());
        if plain {
            return text.clone();
        }
    }
    // JSON is YAML too.
    value.to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn sample() -> Value {
        json!({
            "answers": ["no", "Yes", "0755", "1.5", "", " x ", "a: b", "# c", "~", "null", "/etc/x y"],
            "deep": {"empty": {}, "none": [], "list": [{"a": 1, "b": [1, 2]}, {"a": 2}, [3, [4]]]},
            "float": 0.5,
            "no": true,
            "port": 80,
            "text": "two\nlines \"quoted\" \\ über \u{7}\t\u{85}\u{2028}",
        })
    }

    #[test]
    fn no_module_can_take_their_names() {
        assert_eq!(
            FUNCTIONS.map(|(name, ..)| name),
            caravel_protocol::module::FUNCTIONS
        );
    }

    #[test]
    fn what_is_written_can_be_read_again() {
        for (write, read) in [
            (write_json as Encode, read_json as Decode),
            (write_yaml, read_yaml),
            (write_toml, read_toml),
        ] {
            let text = write(&sample()).unwrap();
            assert_eq!(read(&text).unwrap(), sample(), "{text}");
            assert!(text.ends_with('\n') && !text.ends_with("\n\n"));
        }
        for value in [
            json!([]),
            json!({}),
            json!("no"),
            json!([[1], []]),
            json!(3),
        ] {
            assert_eq!(read_yaml(&write_yaml(&value).unwrap()).unwrap(), value);
        }
    }

    #[test]
    fn yaml_looks_as_people_write_it() {
        let value =
            json!({"services": {"web": {"image": "nginx", "ports": ["80:80", 443]}}, "on": "off"});
        let wanted = "services:\n  web:\n    image: nginx\n    ports:\n      - \"80:80\"\n      - 443\n\"on\": \"off\"\n";
        assert_eq!(write_yaml(&value).unwrap(), wanted);
        let list = json!([{"name": "a", "tags": ["x"]}, ["b"]]);
        let wanted = "- name: a\n  tags:\n    - x\n- - b\n";
        assert_eq!(write_yaml(&list).unwrap(), wanted);
    }
}
