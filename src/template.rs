//! Templates for `File`: text with Luau inside.
//!
//! `<%= value %>` inserts a value, `<% code %>` runs Luau, `<%# note %>` is dropped and
//! `<%%` is a literal `<%`. A template is turned into a Luau chunk with the same line
//! numbers, so errors point at the right line.

use anyhow::{Result, bail};
use mlua::{Lua, LuaSerdeExt, MultiValue, Table, Value};

use crate::engine::{is_from_data, is_handle};

/// What a template can use besides its `vars` and `facts`.
const LIBRARY: [&str; 13] = [
    "assert", "error", "ipairs", "math", "next", "pairs", "print", "select", "string", "table",
    "tonumber", "tostring", "type",
];

/// Makes every loop visit keys in order, so that output depends only on the values and
/// not on how a table was built. Returns the iterator for other tables to use.
const ORDERED: &str = r#"
local rawnext = next
local function before(a, b)
  if type(a) ~= type(b) then
    if type(a) == "number" or type(b) == "number" then return type(a) == "number" end
    return type(a) < type(b)
  end
  if type(a) == "number" or type(a) == "string" then return a < b end
  return false
end
local function ordered(t)
  local keys = {}
  local k = rawnext(t)
  while k ~= nil do
    keys[#keys + 1] = k
    k = rawnext(t, k)
  end
  -- The secrets of a data file that were not opened.
  local meta = getmetatable(t)
  local hidden = type(meta) == "table" and rawget(meta, "__sealed") or {}
  for k in rawnext, hidden do
    if rawget(t, k) == nil then keys[#keys + 1] = k end
  end
  table.sort(keys, before)
  local i = 0
  return function()
    while i < #keys do
      i += 1
      local key = keys[i]
      local value = rawget(t, key)
      if value == nil then value = hidden[key] end
      if value ~= nil then return key, value end
    end
    return nil
  end
end
pairs = ordered
return ordered
"#;

/// Registry name of the ordered iterator.
const ITERATOR: &str = "caravel.ordered";

/// Replace `pairs` with a version that goes in key order.
pub fn install_ordered_pairs(lua: &Lua) -> mlua::Result<()> {
    let ordered: mlua::Function = lua.load(ORDERED).set_name("=caravel").eval()?;
    lua.set_named_registry_value(ITERATOR, ordered)
}

/// The iterator of [`install_ordered_pairs`].
pub fn ordered_pairs(lua: &Lua) -> mlua::Result<mlua::Function> {
    lua.named_registry_value(ITERATOR)
}

/// Turn template text into a Luau chunk that calls `__out` and `__emit`.
pub fn compile(text: &str) -> Result<String> {
    let mut code = String::new();
    // Newlines already written early, after a comment, to be left out later.
    let mut owed = 0usize;
    let mut rest = text;
    let mut line = 1;
    let mut literal = String::new();

    fn newlines(code: &mut String, owed: &mut usize, count: usize) {
        let skip = count.min(*owed);
        *owed -= skip;
        code.extend(std::iter::repeat_n('\n', count - skip));
    }
    fn flush(code: &mut String, owed: &mut usize, literal: &mut String) {
        if literal.is_empty() {
            return;
        }
        code.push_str("__out(\"");
        for c in literal.chars() {
            match c {
                '\\' => code.push_str("\\\\"),
                '"' => code.push_str("\\\""),
                '\n' => code.push_str("\\n"),
                '\r' => code.push_str("\\r"),
                '\0' => code.push_str("\\0"),
                c => code.push(c),
            }
        }
        code.push_str("\");");
        let lines = literal.matches('\n').count();
        literal.clear();
        newlines(code, owed, lines);
    }

    while let Some(start) = rest.find("<%") {
        let (before, tag) = rest.split_at(start);
        literal.push_str(before);
        line += before.matches('\n').count();
        let tag = &tag[2..];
        if let Some(after) = tag.strip_prefix('%') {
            literal.push_str("<%");
            rest = after;
            continue;
        }
        let Some(end) = tag.find("%>") else {
            bail!("line {line}: <% is never closed with %>");
        };
        let (inside, mut after) = (&tag[..end], &tag[end + 2..]);
        let inside_lines = inside.matches('\n').count();
        // Jinja and ERB trim blanks with a dash. In Luau, two of them begin a comment.
        let dash = |found: bool| found && !inside.contains("--");
        if dash(inside.starts_with('-')) || dash(inside.ends_with('-')) {
            bail!(
                "line {line}: write <% and %> without a dash: a <% %> alone on its line leaves \
                 no blank line behind"
            );
        }

        // A code or note tag alone on its line leaves nothing behind.
        let mut trimmed_newline = false;
        if !inside.starts_with('=') {
            let line_start = literal.rfind('\n').map_or(0, |i| i + 1);
            // Only if nothing but blanks precedes it on this line of the template.
            let alone_before = literal[line_start..].chars().all(|c| c == ' ' || c == '\t')
                && (line_start > 0 || before.len() == start_of_line(text, rest, start));
            let next = after.find('\n').map_or(after.len(), |i| i + 1);
            if alone_before && after[..next].trim().is_empty() {
                literal.truncate(line_start);
                trimmed_newline = after[..next].ends_with('\n');
                after = &after[next..];
            }
        }
        flush(&mut code, &mut owed, &mut literal);

        if inside.starts_with('#') {
            newlines(&mut code, &mut owed, inside_lines);
        } else {
            if let Some(expression) = inside.strip_prefix('=') {
                if expression.trim().is_empty() {
                    bail!("line {line}: <%= %> needs a value");
                }
                code.push_str("__emit((");
                code.push_str(expression);
                if expression.contains("--") {
                    code.push('\n');
                    owed += 1;
                }
                code.push_str("));");
            } else {
                code.push_str(inside);
                if inside.contains("--") {
                    code.push('\n');
                    owed += 1;
                }
                code.push(' ');
            }
        }
        line += inside_lines;
        if trimmed_newline {
            newlines(&mut code, &mut owed, 1);
            line += 1;
        }
        rest = after;
    }
    literal.push_str(rest);
    flush(&mut code, &mut owed, &mut literal);
    Ok(code)
}

/// The same JSON with object keys in order. Another crate turns on serde_json's
/// `preserve_order`, so this cannot be left to the map type.
fn sorted(value: serde_json::Value) -> serde_json::Value {
    use serde_json::Value as Json;
    match value {
        Json::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Json::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        Json::Array(list) => Json::Array(list.into_iter().map(sorted).collect()),
        other => other,
    }
}

/// An error naming the template line that is running.
fn at_line(lua: &Lua, message: &str) -> mlua::Error {
    let at = lua
        .inspect_stack(1, |d| {
            let source = d.source().source?.to_string();
            Some(format!(
                "{}:{}: ",
                source.trim_start_matches('@'),
                d.current_line()?
            ))
        })
        .flatten()
        .unwrap_or_default();
    mlua::Error::runtime(format!("{at}{message}"))
}

/// How many bytes of the current template line come before the tag at `start` in `rest`.
fn start_of_line(text: &str, rest: &str, start: usize) -> usize {
    let position = text.len() - rest.len() + start;
    position - text[..position].rfind('\n').map_or(0, |i| i + 1)
}

/// Copy `value` so that loops over its plain tables go in key order. Tables with their
/// own behavior, such as resource handles, are passed as they are.
fn ordered_copy(lua: &Lua, value: Value, meta: &Table, depth: usize) -> mlua::Result<Value> {
    let Value::Table(table) = value else {
        return Ok(value);
    };
    if table.metatable().is_some() && !is_from_data(&table) {
        return Ok(Value::Table(table));
    }
    if depth > 32 {
        return Err(mlua::Error::runtime("vars are nested too deeply"));
    }
    let copy = lua.create_table()?;
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        copy.raw_set(key, ordered_copy(lua, value, meta, depth + 1)?)?;
    }
    copy.set_metatable(Some(meta.clone()))?;
    Ok(Value::Table(copy))
}

/// Whether there is a handle in it, which would look empty in JSON.
fn holds_handle(value: &Value, depth: usize) -> mlua::Result<bool> {
    let Value::Table(table) = value else {
        return Ok(false);
    };
    if is_handle(table) {
        return Ok(true);
    }
    // What is deeper is refused by whatever goes through all of it.
    if depth < 32 {
        for pair in table.pairs::<Value, Value>() {
            if holds_handle(&pair?.1, depth + 1)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Render `text`. `name` is used in errors.
pub fn render(
    lua: &Lua,
    name: &str,
    text: &str,
    vars: Option<Table>,
    facts: &Value,
) -> Result<String> {
    let code = compile(text).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    render_code(lua, name, &code, vars, facts).map_err(|e| {
        // The line is in the message; a traceback through the template adds nothing.
        let message = e.to_string();
        let message = message
            .split("\nstack traceback:")
            .next()
            .unwrap_or_default();
        anyhow::anyhow!("{}", message.trim_start_matches("runtime error: "))
    })
}

fn render_code(
    lua: &Lua,
    name: &str,
    code: &str,
    vars: Option<Table>,
    facts: &Value,
) -> mlua::Result<String> {
    let out = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let env = lua.create_table()?;
    let globals = lua.globals();
    for function in LIBRARY {
        env.raw_set(function, globals.raw_get::<Value>(function)?)?;
    }
    env.raw_set("facts", facts)?;

    let text = std::rc::Rc::clone(&out);
    env.raw_set(
        "__out",
        lua.create_function(move |_, s: mlua::LuaString| {
            text.borrow_mut().push_str(&s.to_str()?);
            Ok(())
        })?,
    )?;
    let text = std::rc::Rc::clone(&out);
    let tostring: mlua::Function = globals.raw_get("tostring")?;
    env.raw_set(
        "__emit",
        lua.create_function(move |lua, values: MultiValue| {
            let mut values = values.into_iter();
            let value = values.next().unwrap_or(Value::Nil);
            let complaint = match &value {
                Value::Nil => Some("<%= %> has no value (nil)"),
                Value::Table(_) => Some("<%= %> was given a table; use to_json or a loop"),
                Value::Function(_) => Some("<%= %> was given a function; call it"),
                _ => None,
            };
            if let Some(complaint) = complaint {
                return Err(at_line(lua, complaint));
            }
            let s: String = tostring.call(value)?;
            text.borrow_mut().push_str(&s);
            Ok(())
        })?,
    )?;
    env.raw_set(
        "to_json",
        lua.create_function(|lua, value: Value| {
            if holds_handle(&value, 0)? {
                return Err(at_line(
                    lua,
                    "to_json was given what a declaration returned; say which properties to write",
                ));
            }
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&sorted(value)).map_err(mlua::Error::external)
        })?,
    )?;

    let ordered = ordered_pairs(lua)?;
    let iterate = lua.create_table()?;
    iterate.raw_set("__iter", ordered)?;
    if let Some(vars) = vars {
        for pair in vars.pairs::<Value, Value>() {
            let (key, value) = pair?;
            if !matches!(key, Value::String(_)) {
                return Err(mlua::Error::runtime(
                    "the keys of vars must be names, as in vars = { port = 80 }",
                ));
            }
            env.raw_set(key, ordered_copy(lua, value, &iterate, 0)?)?;
        }
    }

    let strict = lua.create_table()?;
    strict.raw_set(
        "__index",
        lua.create_function(|lua, (_, key): (Table, String)| -> mlua::Result<()> {
            // Somebody who passed `vars` expects to find it here.
            let hint = match key.as_str() {
                "vars" => "use the names in it directly, as in <%= port %>",
                _ => "pass it in vars, and check that it is not nil",
            };
            Err(at_line(lua, &format!("'{key}' is not defined: {hint}")))
        })?,
    )?;
    env.set_metatable(Some(strict))?;

    lua.load(code)
        .set_name(format!("@{name}"))
        .set_environment(env)
        .exec()?;
    let text = out.borrow().clone();
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, vars: &str) -> Result<String> {
        let lua = Lua::new();
        install_ordered_pairs(&lua).unwrap();
        let vars: Table = lua.load(vars).eval().unwrap();
        render(&lua, "t.tmpl", text, Some(vars), &Value::Nil)
    }

    #[test]
    fn values_loops_and_line_trimming() {
        let text = "# <%= title %>\n<%# a note %>\n<% for _, p in ipairs(ports) do %>\n  <% if p > 1 then %>\nlisten <%= p %>;\n  <% end %>\n<% end %>\nend\n";
        let out = run(text, r#"{ title = "x", ports = {80, 443} }"#).unwrap();
        assert_eq!(out, "# x\nlisten 80;\nlisten 443;\nend\n");
    }

    #[test]
    fn tags_within_a_line_keep_the_line() {
        let out = run(
            "a <% if on then %>yes<% end %> b\n<%= n %> <%% c\n",
            "{ on = true, n = 2 }",
        );
        assert_eq!(out.unwrap(), "a yes b\n2 <% c\n");
        // A tag that ends a line with other text does not eat the newline.
        let out = run("x<% local y = 1 %>\nz", "{}").unwrap();
        assert_eq!(out, "x\nz");
    }

    #[test]
    fn output_does_not_depend_on_how_a_table_was_built() {
        let text = "<% for k, v in s do %>\n<%= k %>=<%= v %>\n<% end %>\n<% for k in pairs(s) do %><%= k %> <% end %>";
        let forward = "local s = {} for _, k in ipairs({'z','a','m','b','q'}) do s[k] = 1 end return { s = s }";
        let backward = "local s = {} for _, k in ipairs({'q','b','m','a','z'}) do s[k] = 1 end return { s = s }";
        let out = run(text, forward).unwrap();
        assert_eq!(out, "a=1\nb=1\nm=1\nq=1\nz=1\na b m q z ");
        assert_eq!(run(text, backward).unwrap(), out);
    }

    #[test]
    fn errors_name_the_line() {
        for (text, expected) in [
            ("one\n<%= nope %>", "t.tmpl:2: 'nope' is not defined"),
            (
                "<% -- note %>\n\n<%= s.missing %>",
                "t.tmpl:3: <%= %> has no value",
            ),
            ("a\nb <% for %>", "t.tmpl:2"),
            ("a\n<% x = 1", "line 2: <% is never closed"),
            (
                "a\n<%= vars.port %>",
                "t.tmpl:2: 'vars' is not defined: use the names in it directly",
            ),
            (
                "a\n<% if s then -%>\n<% end %>",
                "line 2: write <% and %> without a dash",
            ),
            (
                "<%- if s then %>\n<% end %>",
                "line 1: write <% and %> without a dash",
            ),
            ("<%= s -%>", "line 1: write <% and %> without a dash"),
        ] {
            let message = run(text, "{ s = {} }").unwrap_err().to_string();
            assert!(message.contains(expected), "{text:?}: {message}");
        }
    }

    #[test]
    fn a_dash_can_be_part_of_the_code() {
        let text = "<%-- a note --%><% -- another - %><%= -n %> <%= 3 - n %>";
        assert_eq!(run(text, "{ n = 2 }").unwrap(), "-2 1");
        // A name that is passed is there, whatever it is called.
        assert_eq!(run("<%= vars %>", "{ vars = 1 }").unwrap(), "1");
    }

    #[test]
    fn json_has_sorted_keys() {
        let vars =
            "{ c = { workers = 4, names = { 'b', 'a' }, zeta = { y = 1, x = 2 }, a = true } }";
        let out = run("<%= to_json(c) %>", vars).unwrap();
        assert_eq!(
            out,
            r#"{"a":true,"names":["b","a"],"workers":4,"zeta":{"x":2,"y":1}}"#
        );
    }
}
