//! The one style of Caravel code, for `caravel fmt`.
//!
//! StyLua does nearly all of it. Before it, every table that is not a list of plain values gets a line break after its `{`, which makes StyLua write each entry on a line
//! of its own. After it, what StyLua has no setting for: `File{` without a space, the `=` of parameters aligned, and
//! `for ... in {` on one line. Both only ever change space between tokens, which is checked at the end.

use std::collections::BTreeMap;
use std::ops::Range;

use anyhow::{Result, anyhow, bail};
use full_moon::ast::luau::InterpolatedString;
use full_moon::ast::{Ast, Expression, Field, FunctionArgs, GenericFor, TableConstructor};
use full_moon::node::Node;
use full_moon::tokenizer::{Symbol, Token, TokenReference, TokenType};
use full_moon::visitors::Visitor;
use stylua_lib::{CallParenType, Config, IndentType, LuaVersion, OutputVerification, QuoteStyle};

use crate::luau;

const INDENT: usize = 2;
const WIDTH: usize = 120;

/// The code in the style of Caravel. Fails if it does not parse, and never changes what it does.
pub fn format(code: &str) -> Result<String> {
    let mut open = Open {
        code: code.to_string(),
        ..Open::default()
    };
    let expanded = change(code, &mut open, |open| open.edits)?;
    let mut config = Config::new();
    config.syntax = LuaVersion::Luau;
    config.indent_type = IndentType::Spaces;
    config.indent_width = INDENT;
    config.column_width = WIDTH;
    config.quote_style = QuoteStyle::AutoPreferDouble;
    config.call_parentheses = CallParenType::Input;
    let styled = stylua_lib::format_code(&expanded, config, None, OutputVerification::Full)
        .map_err(|e| match e {
            // It looks at its result too, so this is never written.
            stylua_lib::Error::VerificationAstError(_) | stylua_lib::Error::VerificationAstDifference => {
                anyhow!("StyLua, which formats the code, fails on it. Is there a comment in an unusual place?")
            }
            e => anyhow!("{e}"),
        })?;
    let mut ours = Ours {
        code: styled.clone(),
        edits: vec![],
        dedent: BTreeMap::new(),
    };
    let new = change(&styled, &mut ours, Ours::edits)?;
    // StyLua loses those in unusual places.
    let mut left = comments(&new)?;
    for comment in comments(code)? {
        match left.iter().position(|(_, text)| *text == comment.1) {
            Some(at) => drop(left.swap_remove(at)),
            None => bail!("line {}: move this comment to a line of its own", comment.0),
        }
    }
    Ok(new)
}

/// The line and the text of every comment.
fn comments(code: &str) -> Result<Vec<(usize, String)>> {
    let mut found = Comments::default();
    found.visit_ast(&parse(code)?);
    Ok(found.0)
}

#[derive(Default)]
struct Comments(Vec<(usize, String)>);

impl Visitor for Comments {
    fn visit_single_line_comment(&mut self, token: &Token) {
        let text = token.to_string().trim_end().to_string();
        self.0.push((token.start_position().line(), text));
    }
    fn visit_multi_line_comment(&mut self, token: &Token) {
        self.0.push((
            token.start_position().line(),
            token.to_string().replace('\r', ""),
        ));
    }
}

fn parse(code: &str) -> Result<Ast> {
    full_moon::parse_fallible(code, full_moon::LuaVersion::luau())
        .into_result()
        .map_err(|errors| {
            anyhow!(
                "{}",
                errors.first().map(ToString::to_string).unwrap_or_default()
            )
        })
}

/// A piece of the code, and what to put there.
type Edit = (Range<usize>, String);

/// Have a visitor look at the code, and make the changes that it wants.
fn change<V: Visitor + Clone>(
    code: &str,
    visitor: &mut V,
    edits: impl Fn(V) -> Vec<Edit>,
) -> Result<String> {
    visitor.visit_ast(&parse(code)?);
    let mut edits = edits(visitor.clone());
    // From the end, so that the places of the others stay right.
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut new = code.to_string();
    let mut before = code.len();
    for (range, text) in edits.into_iter().rev() {
        let old = code.get(range.clone()).unwrap_or("?");
        if range.end > before || !old.trim().is_empty() || !text.trim().is_empty() {
            bail!(
                "line {}: this is a bug in `caravel fmt`",
                luau::line(code, range.start)
            );
        }
        before = range.start;
        new.replace_range(range, &text);
    }
    if !same_code(code, &new)? {
        bail!("this is a bug in `caravel fmt`: it would change what the code does");
    }
    Ok(new)
}

/// Whether only the space between tokens differs.
fn same_code(a: &str, b: &str) -> Result<bool> {
    let (tokens_a, tokens_b) = (luau::tokens(a)?, luau::tokens(b)?);
    let texts = |code: &str, tokens: Vec<(luau::Token, Range<usize>)>| -> Vec<String> {
        tokens
            .into_iter()
            .map(|(_, at)| code[at].to_string())
            .collect()
    };
    // The tokens have no comments and no text in `...`, so that is compared without any space.
    let dense = |code: &str| code.split_whitespace().collect::<String>();
    Ok(texts(a, tokens_a) == texts(b, tokens_b) && dense(a) == dense(b))
}

fn start(token: &TokenReference) -> usize {
    token.token().start_position().bytes()
}

fn end(token: &TokenReference) -> usize {
    token.token().end_position().bytes()
}

/// Whether a table may be on one line: a list of plain values, such as `{ "nginx", "curl" }`, or an empty one. If it does not
/// fit there, StyLua expands it.
fn is_short(table: &TableConstructor) -> bool {
    let is_block = |token: &TokenReference| {
        [Symbol::LeftBrace, Symbol::Function]
            .iter()
            .any(|s| token.is_symbol(*s))
    };
    (table.fields().iter())
        .all(|field| matches!(field, Field::NoKey(_)) && !field.tokens().any(is_block))
}

/// Finds the tables that begin on one line with their first entry.
#[derive(Clone, Default)]
struct Open {
    code: String,
    edits: Vec<Edit>,
    /// In how many `...` strings this is. A table in one stays as it is.
    text: usize,
}

impl Visitor for Open {
    fn visit_interpolated_string(&mut self, _: &InterpolatedString) {
        self.text += 1;
    }
    fn visit_interpolated_string_end(&mut self, _: &InterpolatedString) {
        self.text -= 1;
    }
    fn visit_table_constructor(&mut self, table: &TableConstructor) {
        let (brace, _) = table.braces().tokens();
        let rest = &self.code[end(brace)..];
        let space = &rest[..rest.len() - rest.trim_start().len()];
        if self.text == 0 && !is_short(table) && !space.contains('\n') {
            self.edits.push((end(brace)..end(brace), "\n".to_string()));
        }
    }
}

/// Finds what differs from the style of StyLua.
#[derive(Clone)]
struct Ours {
    code: String,
    edits: Vec<Edit>,
    /// Where a line begins that moves to the left, and by how much. A loop can be in the table of another one.
    dedent: BTreeMap<usize, usize>,
}

impl Ours {
    fn edits(self) -> Vec<Edit> {
        let Self {
            mut edits, dedent, ..
        } = self;
        let mut moved: Vec<Edit> = (dedent.into_iter())
            .map(|(at, by)| (at..at + by, String::new()))
            .collect();
        // Not where the whole space is replaced.
        moved.retain(|(line, _)| {
            !(edits.iter()).any(|(edit, _)| edit.start < line.end && line.start < edit.end)
        });
        edits.append(&mut moved);
        edits
    }

    /// Put this between two tokens, unless there is more than space, such as a comment.
    fn between(&mut self, from: usize, to: usize, text: &str) -> bool {
        let is_space = (self.code.get(from..to)).is_some_and(|old| old.trim().is_empty());
        if is_space {
            self.edits.push((from..to, text.to_string()));
        }
        is_space
    }

    /// Align the `=` of the entries with a name. Each is on a line of its own.
    fn align(&mut self, table: &TableConstructor) {
        let names: Vec<_> = (table.fields().iter())
            .filter_map(|field| match field {
                Field::NameKey { key, equal, .. } => Some((end(key) - start(key), key, equal)),
                _ => None,
            })
            .filter(|(_, key, _)| {
                let line = self.code[..start(key)].rsplit('\n').next();
                line.is_some_and(|before| before.trim().is_empty())
            })
            .map(|(length, key, equal)| (length, end(key), start(equal)))
            .collect();
        let widest = names.iter().map(|(length, ..)| *length).max().unwrap_or(0);
        for (length, from, to) in names {
            self.between(from, to, &" ".repeat(widest - length + 1));
        }
    }
}

impl Visitor for Ours {
    fn visit_function_args(&mut self, args: &FunctionArgs) {
        match args {
            FunctionArgs::TableConstructor(table) => {
                let brace = start(table.braces().tokens().0);
                let before = self.code[..brace].trim_end().len();
                // Not if a comment ends there, which would then take the brace.
                let line = self.code[..before].rsplit('\n').next().unwrap_or_default();
                if !line.contains("--") {
                    self.between(before, brace, "");
                }
                self.align(table);
            }
            FunctionArgs::Parentheses {
                parentheses,
                arguments,
            } => match (arguments.iter().next(), arguments.len()) {
                (Some(Expression::TableConstructor(table)), _) => self.align(table),
                // A long text, such as `caravel.secret("...")`, gets no shorter on a line of its own.
                (Some(Expression::String(text)), 1) => {
                    let (open, close) = parentheses.tokens();
                    let (from, to) = (end(open), start(text));
                    if self.code[from..to].trim().is_empty()
                        && self.code[end(text)..start(close)].trim().is_empty()
                    {
                        self.between(from, to, "");
                        self.between(end(text), start(close), "");
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// StyLua puts a table of several lines on lines of its own here, indented once more.
    fn visit_generic_for(&mut self, node: &GenericFor) {
        let mut all = node.expressions().iter();
        let (Some(Expression::TableConstructor(table)), None) = (all.next(), all.next()) else {
            return;
        };
        let (open, close) = table.braces().tokens();
        let (from, to) = (end(node.in_token()), start(open));
        let (after, end_of_line) = (end(close), start(node.do_token()));
        let is_space = |range: Range<usize>| self.code[range].trim().is_empty();
        if !self.code[from..to].contains('\n')
            || !is_space(from..to)
            || !is_space(after..end_of_line)
        {
            return;
        }
        self.between(from, to, " ");
        self.between(after, end_of_line, " ");
        // Only space that begins a line, and not a line of a text or comment.
        for token in table
            .tokens()
            .flat_map(|t| t.leading_trivia().chain(t.trailing_trivia()))
        {
            let at = token.start_position().bytes();
            if let TokenType::Whitespace { characters } = token.token_type()
                && at > to
                && at < after
                && self.code[..at].ends_with('\n')
                && characters.starts_with(&" ".repeat(INDENT))
            {
                *self.dedent.entry(at).or_default() += INDENT;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How `code` is formatted, which formatting again does not change.
    fn formatted(code: &str) -> String {
        let new = format(code).unwrap_or_else(|e| panic!("{e:#}:\n{code}"));
        assert_eq!(format(&new).unwrap(), new, "formatted twice");
        new
    }

    #[test]
    fn a_resource_has_aligned_parameters_and_no_space() {
        let code =
            "caravel.core.File { path='/x',content = [[\n a = 1\n]], -- why\n  mode=\"0644\" }";
        let want = "caravel.core.File{\n  path    = \"/x\",\n  content = [[\n a = 1\n]], -- why\n  mode    = \"0644\",\n}\n";
        assert_eq!(formatted(code), want);
        assert_eq!(
            formatted("f({ a = 1, bcd = 2 }, 3)"),
            "f({\n  a   = 1,\n  bcd = 2,\n}, 3)\n"
        );
    }

    #[test]
    fn only_a_list_of_plain_values_may_be_on_one_line() {
        for (code, want) in [
            ("P{ name = {'a',b.c} }", "P{\n  name = { \"a\", b.c },\n}\n"),
            // As somebody wrote it, for example so that a diff shows what was added.
            (
                "P{ name = {\n'a' } }",
                "P{\n  name = {\n    \"a\",\n  },\n}\n",
            ),
            (
                "local a = { 1, f(2), {3, 4} }",
                "local a = {\n  1,\n  f(2),\n  { 3, 4 },\n}\n",
            ),
            // Only parameters are aligned.
            (
                "return { { a = 1, bcd = 2 }, }",
                "return {\n  {\n    a = 1,\n    bcd = 2,\n  },\n}\n",
            ),
            (
                "local a = { ['x'] = 1 }",
                "local a = {\n  [\"x\"] = 1,\n}\n",
            ),
        ] {
            assert_eq!(formatted(code), want);
        }
        let long = format!("local a = {{ {} }}\n", vec!["\"parrot\""; 14].join(", "));
        assert_eq!(formatted(&long).lines().count(), 16);
        for same in [
            "local a = {}\n",
            "f{}\n",
            "local a: { [string]: number } = {}\n",
            "local s = `{f({ a = 1 })}`\n",
            "for _, name in { \"a\", \"b\" } do\n  f(name)\nend\n",
        ] {
            assert_eq!(formatted(same), same);
        }
    }

    #[test]
    fn a_long_text_stays_in_its_brackets() {
        let long = "x".repeat(200);
        let code = format!("return {{\n  password = caravel.secret(\"{long}\"),\n}}\n");
        assert_eq!(formatted(&code), code);
        let comment = format!("f(\n  -- why\n  \"{long}\"\n)\n");
        assert_eq!(formatted(&comment), comment);
    }

    #[test]
    fn a_loop_over_a_table_begins_on_its_line() {
        let want = "do\n  for _, name in {\n    \"a\",\n    [[\n    b]],\n    {\n      a = 1,\n    },\n  } do\n    f(name)\n  end\nend\n";
        assert_eq!(
            formatted("do for _, name in { \"a\", [[\n    b]], {a=1} } do f(name) end end"),
            want
        );
    }

    #[test]
    fn a_loop_in_the_table_of_a_loop() {
        let want = "for _, f in {\n  function()\n    for _, x in {\n      a = 1,\n    } do\n      print(x)\n    end\n  end,\n} do\n  f()\nend\n";
        assert_eq!(
            formatted(
                "for _, f in { function() for _, x in { a = 1 } do print(x) end end } do f() end"
            ),
            want
        );
    }

    #[test]
    fn comments_stay() {
        let code = "File{ -- one\n  --[[ two ]] a = 1, -- three\n  -- four\n  bcd = --[[ five ]] 2,\n  -- six\n}\n";
        let new = formatted(code);
        for word in ["one", "two", "three", "four", "five", "six"] {
            assert_eq!(new.matches(word).count(), 1, "{word} in {new}");
        }
        let lost = format("File{\n  bcd --[[ five ]] = 2,\n}").unwrap_err();
        assert_eq!(
            lost.to_string(),
            "line 2: move this comment to a line of its own"
        );
        // StyLua makes code of these that does not parse. It must never come out of here.
        for code in ["for _, a in -- why\n{ 1 } do end", "f -- why\n{ a = 1 }"] {
            if let Ok(new) = format(code) {
                assert!(new.contains("-- why\n") && format(&new).is_ok(), "{new}");
            }
        }
    }

    #[test]
    fn a_mistake_is_an_error() {
        assert!(format("local = 1").is_err());
        assert!(format("f{ a = }").is_err());
    }
}
