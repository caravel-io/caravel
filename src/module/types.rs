//! The Luau types that describe a module's resource: `Params` and `Returns`.
//!
//! Only as much of the language is understood as a parameter needs. The editor's language
//! server reads the same types, and checks the module's code against them.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use mlua::{Lua, Value as LuaValue};
use serde_json::{Map, Value, json};

use crate::luau::{Token, line, literal, tokens};

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Any,
    Nil,
    String,
    Number,
    Boolean,
    /// A file in the user's project: a relative one starts there, not in the module.
    Path,
    /// Exactly this string.
    Literal(String),
    /// What another resource returned, such as `ServiceHandle`.
    Handle(String),
    /// As written.
    Function(String),
    List(Box<Type>),
    Map(Box<Type>),
    Table(Vec<Field>),
    Union(Vec<Type>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    /// From the `---` comment above it.
    pub doc: String,
    pub kind: Type,
}

/// A type declared in a file, with the comment above it.
pub struct Declared {
    pub doc: String,
    pub fields: Vec<Field>,
}

/// The types that a file declares.
pub struct Types<'a> {
    code: &'a str,
    tokens: Vec<(Token, std::ops::Range<usize>)>,
    /// Where each type's own tokens start, and where its declaration does.
    found: HashMap<&'a str, (usize, usize)>,
}

impl<'a> Types<'a> {
    pub fn read(code: &'a str) -> Result<Self> {
        let mut types = Self {
            code,
            tokens: tokens(code)?,
            found: HashMap::new(),
        };
        for i in 0..types.tokens.len() {
            let name = types.word(i + 1);
            if types.word(i) != "type" || name.is_empty() || !types.is(i + 2, b'=') {
                continue;
            }
            let start = match i.checked_sub(1) {
                Some(before) if types.word(before) == "export" => before,
                _ => i,
            };
            if types.found.insert(name, (i + 3, start)).is_some() {
                bail!("line {}: there are two types {name}", types.line(i));
            }
        }
        Ok(types)
    }

    /// The table type called `name`, or `None` if there is none.
    pub fn table(&self, name: &str) -> Result<Option<Declared>> {
        let Some(&(at, start)) = self.found.get(name) else {
            return Ok(None);
        };
        let (kind, _) = self.union(at, &mut vec![name])?;
        let Type::Table(fields) = kind else {
            bail!(
                "line {}: {name} must be a table with named fields, as in {{ name: string }}",
                self.line(start)
            );
        };
        Ok(Some(Declared {
            doc: self.doc(start),
            fields,
        }))
    }

    fn word(&self, i: usize) -> &'a str {
        match self.tokens.get(i) {
            Some((Token::Word, span)) => &self.code[span.clone()],
            _ => "",
        }
    }

    fn is(&self, i: usize, symbol: u8) -> bool {
        matches!(self.tokens.get(i), Some((Token::Symbol(s), _)) if *s == symbol)
    }

    fn line(&self, i: usize) -> usize {
        let end = self.code.len();
        line(self.code, self.tokens.get(i).map_or(end, |t| t.1.start))
    }

    fn expect(&self, i: usize, symbol: u8) -> Result<usize> {
        if !self.is(i, symbol) {
            bail!("line {}: expected `{}`", self.line(i), symbol as char);
        }
        Ok(i + 1)
    }

    /// The `---` lines straight above a token.
    fn doc(&self, i: usize) -> String {
        let from = match i.checked_sub(1) {
            Some(before) => self.tokens[before].1.end,
            None => 0,
        };
        let above = &self.code[from..self.tokens[i].1.start];
        // What follows the previous token on its line is not about this one, and neither is
        // the indentation of this one.
        let mut lines: Vec<&str> = above.lines().skip(usize::from(i > 0)).collect();
        if !above.ends_with('\n') {
            lines.pop();
        }
        let mut doc: Vec<&str> = lines
            .iter()
            .rev()
            .map_while(|l| l.trim().strip_prefix("---"))
            .map(|l| l.strip_prefix(' ').unwrap_or(l).trim_end())
            .collect();
        doc.reverse();
        doc.join("\n")
    }

    /// The type starting at a token, and the token after it. `inside` are the types being
    /// read, as one that contains itself has no end.
    fn union(&self, mut at: usize, inside: &mut Vec<&'a str>) -> Result<(Type, usize)> {
        if self.is(at, b'|') {
            at += 1;
        }
        let mut all = vec![];
        loop {
            let (kind, next) = self.single(at, inside)?;
            at = next;
            match kind {
                Type::Union(more) => all.extend(more),
                one => all.push(one),
            }
            while self.is(at, b'?') {
                all.push(Type::Nil);
                at += 1;
            }
            if self.is(at, b'&') {
                bail!("line {}: `&` is not supported here", self.line(at));
            }
            if !self.is(at, b'|') {
                break;
            }
            at += 1;
        }
        let mut kinds: Vec<Type> = vec![];
        for kind in all {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        Ok(match kinds.len() {
            1 => (kinds.remove(0), at),
            _ => (Type::Union(kinds), at),
        })
    }

    fn single(&self, at: usize, inside: &mut Vec<&'a str>) -> Result<(Type, usize)> {
        if let Some((Token::Text, span)) = self.tokens.get(at) {
            return Ok((Type::Literal(literal(&self.code[span.clone()])?), at + 1));
        }
        if self.is(at, b'{') {
            return self.braces(at + 1, inside);
        }
        if self.is(at, b'(') {
            let end = self.closing(at)?;
            if !(self.is(end + 1, b'-') && self.is(end + 2, b'>')) {
                let (kind, next) = self.union(at + 1, inside)?;
                return Ok((kind, self.expect(next, b')')?));
            }
            let result = end + 3;
            let next = if self.is(result, b'(') {
                self.closing(result)? + 1
            } else {
                self.single(result, inside)?.1
            };
            let text = &self.code[self.tokens[at].1.start..self.tokens[next - 1].1.end];
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            return Ok((Type::Function(text), next));
        }
        let name = self.word(at);
        let kind = match name {
            "" => bail!("line {}: expected a type", self.line(at)),
            "string" => Type::String,
            "number" => Type::Number,
            "boolean" | "true" | "false" => Type::Boolean,
            "nil" => Type::Nil,
            "any" | "unknown" => Type::Any,
            "Path" => Type::Path,
            _ if inside.contains(&name) => {
                bail!("line {}: {name} contains itself", self.line(at))
            }
            _ => match self.found.get(name) {
                Some(&(start, _)) => {
                    inside.push(name);
                    let (kind, _) = self.union(start, inside)?;
                    inside.pop();
                    kind
                }
                None if name.ends_with("Handle") => Type::Handle(name.to_string()),
                None => bail!(
                    "line {}: there is no type {name}; use string, number, boolean, Path, any, a \
                     list {{ string }}, a table, or a type declared in this file",
                    self.line(at)
                ),
            },
        };
        if self.is(at + 1, b'.') || self.is(at + 1, b'<') {
            bail!(
                "line {}: only plain type names are supported here",
                self.line(at)
            );
        }
        Ok((kind, at + 1))
    }

    /// The token that closes the bracket at `open`.
    fn closing(&self, open: usize) -> Result<usize> {
        let mut depth = 0;
        for (i, (token, _)) in self.tokens.iter().enumerate().skip(open) {
            match token {
                Token::Symbol(b'(') => depth += 1,
                Token::Symbol(b')') => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Ok(i);
            }
        }
        bail!("line {}: this `(` is never closed", self.line(open))
    }

    /// The rest of a type after its `{`: a table, a list, or a table with any keys.
    fn braces(&self, mut at: usize, inside: &mut Vec<&'a str>) -> Result<(Type, usize)> {
        if self.is(at, b'[') {
            let (_, next) = self.union(at + 1, inside)?;
            let next = self.expect(self.expect(next, b']')?, b':')?;
            let (kind, mut next) = self.union(next, inside)?;
            if self.is(next, b',') || self.is(next, b';') {
                next += 1;
            }
            return Ok((Type::Map(Box::new(kind)), self.expect(next, b'}')?));
        }
        let named = !self.word(at).is_empty() && self.is(at + 1, b':');
        if !named && !self.is(at, b'}') {
            let (kind, next) = self.union(at, inside)?;
            return Ok((Type::List(Box::new(kind)), self.expect(next, b'}')?));
        }
        let mut fields: Vec<Field> = vec![];
        while !self.is(at, b'}') {
            let name = self.word(at);
            if name.is_empty() {
                bail!("line {}: expected a name", self.line(at));
            }
            if fields.iter().any(|f| f.name == name) {
                bail!("line {}: {name} is there twice", self.line(at));
            }
            let doc = self.doc(at);
            let (kind, next) = self.union(self.expect(at + 1, b':')?, inside)?;
            fields.push(Field {
                name: name.to_string(),
                doc,
                kind,
            });
            at = next;
            if self.is(at, b',') || self.is(at, b';') {
                at += 1;
            } else if !self.is(at, b'}') {
                bail!("line {}: expected `,` or `}}`", self.line(at));
            }
        }
        Ok((Type::Table(fields), at + 1))
    }
}

/// How a Lua value is called in messages.
fn called(value: &LuaValue) -> &'static str {
    match value {
        LuaValue::Nil => "nothing",
        LuaValue::Boolean(_) => "true or false",
        LuaValue::Integer(_) | LuaValue::Number(_) => "a number",
        LuaValue::String(_) => "a string",
        LuaValue::Table(_) => "a table",
        LuaValue::Function(_) => "a function",
        _ => "something else",
    }
}

impl Type {
    /// The parts of a type that can be one of several.
    fn options(&self) -> &[Type] {
        match self {
            Type::Union(all) => all,
            one => std::slice::from_ref(one),
        }
    }

    pub fn is_optional(&self) -> bool {
        (self.options().iter()).any(|t| matches!(t, Type::Nil | Type::Any))
    }

    /// As in a Luau definitions file, leaving out that it may be nil.
    fn luau(&self) -> String {
        let options: Vec<String> = (self.options().iter())
            .filter(|t| **t != Type::Nil)
            .map(|t| match t {
                Type::Any | Type::Union(_) => "any".into(),
                Type::Nil => "nil".into(),
                Type::String => "string".into(),
                Type::Number => "number".into(),
                Type::Boolean => "boolean".into(),
                Type::Path => "Path".into(),
                Type::Literal(text) => format!("{text:?}"),
                Type::Handle(name) => name.clone(),
                Type::Function(text) => format!("({text})"),
                Type::List(of) => format!("{{ {} }}", of.nullable_luau()),
                Type::Map(of) => format!("{{ [string]: {} }}", of.nullable_luau()),
                Type::Table(fields) => {
                    let fields: Vec<String> = (fields.iter())
                        .map(|f| format!("{}: {}", f.name, f.kind.nullable_luau()))
                        .collect();
                    format!("{{ {} }}", fields.join(", "))
                }
            })
            .collect();
        options.join(" | ")
    }

    fn nullable_luau(&self) -> String {
        match self.is_optional() && *self != Type::Any {
            true => format!("({})?", self.luau()),
            false => self.luau(),
        }
    }

    /// In words, for the documentation.
    fn words(&self) -> String {
        let options: Vec<String> = (self.options().iter())
            .filter(|t| **t != Type::Nil)
            .map(|t| match t {
                Type::Any | Type::Union(_) => "any".into(),
                Type::Nil => "nil".into(),
                Type::String => "string".into(),
                Type::Number => "number".into(),
                Type::Boolean => "boolean".into(),
                Type::Path => "path".into(),
                Type::Literal(text) => format!("{text:?}"),
                Type::Handle(name) => name.trim_end_matches("Handle").replace('_', "."),
                Type::Function(_) => "function".into(),
                Type::List(of) => match &**of {
                    Type::String | Type::Number | Type::Boolean | Type::Path => {
                        format!("list of {}s", of.words())
                    }
                    Type::Table(_) => "list of tables".into(),
                    _ => "list".into(),
                },
                Type::Map(of) => match &**of {
                    Type::String | Type::Number | Type::Boolean => {
                        format!("table of {}s", of.words())
                    }
                    _ => "table".into(),
                },
                Type::Table(_) => "table".into(),
            })
            .collect();
        let literals = (self.options().iter()).all(|t| matches!(t, Type::Literal(_) | Type::Nil));
        options.join(if literals { ", " } else { " or " })
    }

    /// What a value should have been, for messages.
    fn wanted(&self) -> String {
        let options: Vec<String> = (self.options().iter())
            .filter(|t| **t != Type::Nil)
            .map(|t| match t {
                Type::String => "a string".into(),
                Type::Number => "a number".into(),
                Type::Boolean => "true or false".into(),
                Type::Path => "a path".into(),
                Type::Literal(text) => format!("{text:?}"),
                Type::Function(_) => "a function".into(),
                Type::List(_) => "a list".into(),
                Type::Handle(_) => format!("what {} returned", t.words()),
                _ => "a table".into(),
            })
            .collect();
        options.join(" or ")
    }

    /// Check a value and return it, with paths starting at `base`. `at` is what to call it.
    /// Messages never quote it, as it could be a secret.
    pub fn take(&self, lua: &Lua, value: LuaValue, at: &str, base: &Path) -> Result<LuaValue> {
        let options = self.options();
        if let [only] = options {
            return only.take_one(lua, value, at, base);
        }
        let mut failures = vec![];
        for kind in options {
            match kind.take_one(lua, value.clone(), at, base) {
                Ok(value) => return Ok(value),
                Err(e) => failures.push((kind, e)),
            }
        }
        // If only one of them is a table, what is wrong inside it says more.
        let mut tables = (failures.iter_mut())
            .filter(|(kind, _)| matches!(kind, Type::Table(_) | Type::List(_) | Type::Map(_)));
        if value.is_table()
            && let (Some((_, e)), None) = (tables.next(), tables.next())
        {
            bail!("{e}");
        }
        self.wrong(&value, at)
    }

    fn wrong<T>(&self, value: &LuaValue, at: &str) -> Result<T> {
        if value.is_nil() {
            bail!("{at} is required");
        }
        // For one of several strings, that it is a string does not help.
        let found = match value {
            LuaValue::String(_) => String::new(),
            other => format!(", not {}", called(other)),
        };
        bail!("{at} must be {}{found}", self.wanted())
    }

    fn take_one(&self, lua: &Lua, value: LuaValue, at: &str, base: &Path) -> Result<LuaValue> {
        let fits = match (self, &value) {
            (Type::Any, _) | (Type::Nil, LuaValue::Nil) => true,
            (Type::String | Type::Path, LuaValue::String(_)) => true,
            (Type::Number, LuaValue::Integer(_) | LuaValue::Number(_)) => true,
            (Type::Boolean, LuaValue::Boolean(_)) => true,
            (Type::Literal(wanted), LuaValue::String(s)) => s.as_bytes() == wanted.as_bytes(),
            (Type::Function(_), LuaValue::Function(_)) => true,
            (
                Type::Handle(_) | Type::List(_) | Type::Map(_) | Type::Table(_),
                LuaValue::Table(_),
            ) => true,
            _ => false,
        };
        if !fits {
            return self.wrong(&value, at);
        }
        let table = match &value {
            LuaValue::String(path) if *self == Type::Path => {
                let path = path.to_str().context("a path must be valid UTF-8")?;
                let full = base.join(&*path);
                return Ok(LuaValue::String(
                    lua.create_string(full.to_string_lossy().as_bytes())?,
                ));
            }
            LuaValue::Table(table) => table,
            _ => return Ok(value),
        };
        let copy = lua.create_table()?;
        match self {
            Type::List(of) => {
                let length = table.raw_len();
                if table.pairs::<LuaValue, LuaValue>().count() != length {
                    bail!("{at} must be a list, without names or gaps");
                }
                for i in 1..=length {
                    let item = of.take(lua, table.raw_get(i)?, &format!("{at}[{i}]"), base)?;
                    copy.raw_set(i, item)?;
                }
            }
            Type::Map(of) => {
                for pair in table.pairs::<LuaValue, LuaValue>() {
                    let (key, item) = pair?;
                    let LuaValue::String(name) = &key else {
                        bail!("{at} must have a name for every value");
                    };
                    let name = format!("{at}.{}", name.to_string_lossy());
                    copy.raw_set(key, of.take(lua, item, &name, base)?)?;
                }
            }
            Type::Table(fields) => {
                let prefix = match at {
                    "" => String::new(),
                    at => format!("{at}."),
                };
                for pair in table.pairs::<LuaValue, LuaValue>() {
                    let key = match pair?.0 {
                        LuaValue::String(key) => key.to_string_lossy(),
                        _ => bail!("every value needs a name, as in {{ name = \"...\" }}"),
                    };
                    if !fields.iter().any(|f| f.name == key) {
                        let known: Vec<String> =
                            fields.iter().map(|f| format!("`{}`", f.name)).collect();
                        bail!(
                            "unknown field `{prefix}{key}`, expected one of {}",
                            known.join(", ")
                        );
                    }
                }
                for f in fields {
                    let name = format!("{prefix}{}", f.name);
                    let item = f.kind.take(lua, table.raw_get(&*f.name)?, &name, base)?;
                    copy.raw_set(&*f.name, item)?;
                }
            }
            // A handle's values change, so it stays the same table.
            _ => return Ok(value),
        }
        Ok(LuaValue::Table(copy))
    }
}

/// The schema the documentation and editor types are made from.
pub fn schema(doc: &str, fields: &[Field]) -> Value {
    let mut properties = Map::new();
    for f in fields {
        let mut field = json!({
            "description": f.doc,
            "x-luau": f.kind.luau(),
            "x-type": f.kind.words(),
        });
        if matches!(&f.kind, Type::Function(text) if text.starts_with("()")) {
            field["x-action"] = true.into();
        }
        properties.insert(f.name.clone(), field);
    }
    let required: Vec<&str> = (fields.iter())
        .filter(|f| !f.kind.is_optional())
        .map(|f| f.name.as_str())
        .collect();
    json!({
        "type": "object",
        "description": doc,
        "properties": properties,
        "required": required,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = r#"--!strict
-- Not about the type.

--- A website.
---
--- With a second paragraph.
export type Params = {
  --- Its name.
  name: string, --- not about port
  port: number?,
  -- a note
  --- One of two.
  --- Two lines.
  protocol: ("http" | "https")?,
  aliases: { string }?,
  env: { [string]: string | number }?;
  root: Path?,
  locations: { Location }?,
  service: ServiceHandle?,
  done: (() -> ())?,
  check: ((name: string, n: number) -> (boolean, string))?,
  both: string | { string },
  extra: any,
}

type Location = { path: string, deny: boolean? }

local x: string = type(1) -- type Params = nonsense

return function(p: Params) end
"#;

    fn params() -> Declared {
        let types = Types::read(CODE).unwrap();
        assert!(types.table("Returns").unwrap().is_none());
        types.table("Params").unwrap().unwrap()
    }

    #[test]
    fn reads_types_and_their_comments() {
        let params = params();
        assert_eq!(params.doc, "A website.\n\nWith a second paragraph.");
        let shown: Vec<String> = (params.fields.iter())
            .map(|f| {
                let optional = if f.kind.is_optional() { "?" } else { "" };
                format!(
                    "{}{optional}: {} [{}] {}",
                    f.name,
                    f.kind.luau(),
                    f.kind.words(),
                    f.doc.replace('\n', "/")
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                "name: string [string] Its name.",
                "port?: number [number] ",
                r#"protocol?: "http" | "https" ["http", "https"] One of two./Two lines."#,
                "aliases?: { string } [list of strings] ",
                "env?: { [string]: string | number } [table] ",
                "root?: Path [path] ",
                "locations?: { { path: string, deny: (boolean)? } } [list of tables] ",
                "service?: ServiceHandle [Service] ",
                "done?: (() -> ()) [function] ",
                "check?: ((name: string, n: number) -> (boolean, string)) [function] ",
                "both: string | { string } [string or list of strings] ",
                "extra?: any [any] ",
            ]
        );
    }

    #[test]
    fn explains_types_it_cannot_use() {
        for (code, message) in [
            ("type Params = { a: strng }", "there is no type strng"),
            (
                "type Params = {\n a: { b: Params } }",
                "line 2: Params contains itself",
            ),
            ("type Params = string", "must be a table"),
            ("type Params = { a: string b: string }", "expected `,`"),
            ("type Params = { a: string", "expected `,`"),
            (
                "type Params = { a: Array<string> }",
                "there is no type Array",
            ),
            ("type Params = { a: string, a: number }", "a is there twice"),
            ("type Params = { a: { b: string } & { c: string } }", "`&`"),
            ("type Params = {} type Params = {}", "two types"),
            ("type Params = { a: (string }", "never closed"),
            ("type Params = {}\nlocal x = \"", "line 2: unfinished"),
            ("type Params =", "expected a type"),
        ] {
            let result = Types::read(code).and_then(|t| t.table("Params"));
            let error = result.map(|_| ()).unwrap_err().to_string();
            assert!(error.contains(message), "{code}: {error}");
        }
    }

    #[test]
    fn checks_values() {
        let lua = Lua::new();
        let kind = Type::Table(params().fields);
        let take = |code: &str| {
            let value = lua.load(format!("return {code}")).eval().unwrap();
            kind.take(&lua, value, "", Path::new("/project"))
                .map_err(|e| e.to_string())
        };
        let good = take(
            r#"{ name = "a", both = "b", port = 1, protocol = "http", aliases = { "x", "y" },
                 env = { A = "b", C = 1 }, root = "files/x", locations = { { path = "/" } },
                 done = function() end, extra = print }"#,
        );
        let good = good.unwrap();
        let good = good.as_table().unwrap();
        assert_eq!(good.get::<String>("root").unwrap(), "/project/files/x");
        assert_eq!(good.get::<Vec<String>>("aliases").unwrap(), ["x", "y"]);
        let absolute = take(r#"{ name = "a", both = { "b" }, root = "/x" }"#).unwrap();
        let absolute = absolute.as_table().unwrap();
        assert_eq!(absolute.get::<String>("root").unwrap(), "/x");

        for (code, message) in [
            ("{ both = 'b' }", "name is required"),
            ("{ name = 'a' }", "both is required"),
            (
                "{ name = 1, both = 'b' }",
                "name must be a string, not a number",
            ),
            (
                "{ name = 'a', both = 1 }",
                "both must be a string or a list, not a number",
            ),
            (
                "{ name = 'a', both = 'b', protocol = 'hunter2' }",
                r#"protocol must be "http" or "https""#,
            ),
            (
                "{ name = 'a', both = 'b', prot = 1 }",
                "unknown field `prot`, expected one of `name`",
            ),
            (
                "{ name = 'a', both = 'b', aliases = { 'x', 2 } }",
                "aliases[2] must be a string",
            ),
            (
                "{ name = 'a', both = 'b', aliases = { x = 'y' } }",
                "aliases must be a list",
            ),
            (
                "{ name = 'a', both = 'b', env = { A = true } }",
                "env.A must be",
            ),
            (
                "{ name = 'a', both = 'b', locations = { { pth = '/' } } }",
                "unknown field `locations[1].pth`",
            ),
            ("{ 'a' }", "every value needs a name"),
        ] {
            let error = take(code).unwrap_err();
            assert!(error.contains(message), "{code}: {error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
    }
}
