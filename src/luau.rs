//! Splitting Luau code into tokens, without understanding all of it.

use std::ops::Range;

use anyhow::{Context as _, Result, anyhow, bail};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Token {
    /// A name, keyword or number.
    Word,
    /// A complete `"..."`, `'...'` or `[[...]]`.
    Text,
    /// Any other character, and the edges of the text in a `` `...` `` string.
    Symbol(u8),
}

/// Split Luau code into tokens, leaving out spaces and comments. This knows just enough of
/// the language to be sure what is code and what is a string or a comment.
pub fn tokens(code: &str) -> Result<Vec<(Token, Range<usize>)>> {
    let bytes = code.as_bytes();
    let unfinished = |what: &str, at: usize| anyhow!("line {}: unfinished {what}", line(code, at));
    let mut found = vec![];
    // For each `{` still open: whether it is in a `...` string, which its `}` resumes.
    let mut braces: Vec<bool> = vec![];
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let byte = bytes[at];
        let mut in_template = false;
        let token = match byte {
            _ if byte.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'-' if bytes.get(at + 1) == Some(&b'-') => {
                at = match long_bracket(&code[at + 2..]) {
                    Some(length) => at + 2 + length.ok_or_else(|| unfinished("comment", start))?,
                    None => code[at..].find('\n').map_or(code.len(), |i| at + i),
                };
                continue;
            }
            b'"' | b'\'' => {
                at += 1;
                loop {
                    match bytes.get(at) {
                        Some(b'\\') if code[at..].starts_with("\\z") => {
                            at += 2;
                            while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
                                at += 1;
                            }
                        }
                        Some(b'\\') if code[at..].starts_with("\\\r\n") => at += 3,
                        Some(b'\\') => at += 2,
                        Some(b) if *b == byte => break,
                        None | Some(b'\n') => return Err(unfinished("string", start)),
                        Some(_) => at += 1,
                    }
                }
                at += 1;
                Token::Text
            }
            b'[' if let Some(length) = long_bracket(&code[at..]) => {
                at += length.ok_or_else(|| unfinished("[[ ]]", start))?;
                Token::Text
            }
            _ if is_word(byte) => {
                while bytes.get(at).is_some_and(|b| is_word(*b)) {
                    at += 1;
                }
                Token::Word
            }
            _ => {
                at += 1;
                match byte {
                    b'`' => in_template = true,
                    b'{' => braces.push(false),
                    b'}' => in_template = braces.pop() == Some(true),
                    _ => {}
                }
                Token::Symbol(byte)
            }
        };
        found.push((token, start..at));
        // The text of a `...` string, up to its end or the next `{`.
        while in_template {
            match bytes.get(at) {
                Some(b'\\') => at += 2,
                Some(b @ (b'`' | b'{')) => {
                    if *b == b'{' {
                        braces.push(true);
                    }
                    found.push((Token::Symbol(*b), at..at + 1));
                    at += 1;
                    in_template = false;
                }
                Some(_) => at += 1,
                None => return Err(unfinished("` string", start)),
            }
        }
    }
    Ok(found)
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii()
}

/// The length of the `[[...]]` or `[=[...]=]` at the start of `s`: `None` if there is
/// none, `Some(None)` if it never ends.
fn long_bracket(s: &str) -> Option<Option<usize>> {
    let rest = s.strip_prefix('[')?;
    let level = rest.len() - rest.trim_start_matches('=').len();
    let body = rest[level..].strip_prefix('[')?;
    let close = format!("]{}]", "=".repeat(level));
    Some(
        body.find(&close)
            .map(|end| s.len() - body.len() + end + close.len()),
    )
}

/// The line number of a position in `code`.
pub fn line(code: &str, at: usize) -> usize {
    code[..at].matches('\n').count() + 1
}

/// The value of a Lua string literal.
pub fn literal(text: &str) -> Result<String> {
    if let Some(length) = long_bracket(text) {
        length.context("unfinished [[ ]]")?;
        let level = text[1..].len() - text[1..].trim_start_matches('=').len();
        let body = &text[level + 2..text.len() - level - 2];
        // As in Lua, a newline straight after the opening bracket is not part of it.
        return Ok(body.strip_prefix('\n').unwrap_or(body).to_string());
    }
    let mut value = String::new();
    let mut chars = text[1..text.len() - 1].chars();
    while let Some(c) = chars.next() {
        value.push(match c {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(c @ ('\\' | '"' | '\'')) => c,
                _ => bail!("unsupported escape in a string; use [[ ]] instead"),
            },
            c => c,
        });
    }
    Ok(value)
}
