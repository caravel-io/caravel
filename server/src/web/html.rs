//! HTML in which nothing can be left unescaped by mistake.
//!
//! Only [`html!`] makes an [`Html`], from a literal in our own code. Every value that it fills in is
//! escaped, unless it is an `Html` itself.

use std::fmt::{self, Display, Formatter, Write as _};

use caravel_protocol::output::{is_hidden, plain};

/// A piece of a page.
#[derive(Clone, Default)]
pub struct Html(String);

impl Html {
    /// Only for [`html!`].
    pub fn made(text: String) -> Self {
        Self(text)
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl FromIterator<Html> for Html {
    fn from_iter<I: IntoIterator<Item = Html>>(pieces: I) -> Self {
        Self(pieces.into_iter().map(|piece| piece.0).collect())
    }
}

/// What can be filled in.
pub trait Show {
    fn show(&self, f: &mut Formatter) -> fmt::Result;
}

impl Show for Html {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Show for str {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        // Nothing invisible, and nothing that reverses the direction of the text, either.
        plain(self, usize::MAX)
            .chars()
            .try_for_each(|c| escape(c, f))
    }
}

fn escape(c: char, f: &mut Formatter) -> fmt::Result {
    match c {
        '&' => f.write_str("&amp;"),
        '<' => f.write_str("&lt;"),
        '>' => f.write_str("&gt;"),
        '"' => f.write_str("&quot;"),
        '\'' => f.write_str("&#39;"),
        c => f.write_char(c),
    }
}

/// Text with its line breaks and tabs, for a `<pre>`: a command, or what it printed. All else that cannot be seen, or looks like a space and is
/// none, is written out, so that a command is what it looks like.
pub struct Lines<'a>(pub &'a str);

impl Show for Lines<'_> {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        for c in self.0.replace("\r\n", "\n").chars() {
            let blank = c.is_whitespace() && !matches!(c, ' ' | '\n' | '\t')
                || matches!(c, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{2800}'
                    | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}');
            let control = c.is_control() && !matches!(c, '\n' | '\t');
            match blank || control || is_hidden(c) {
                true => write!(f, "{}", c.escape_default())?,
                false => escape(c, f)?,
            }
        }
        Ok(())
    }
}

/// Text that has to come back as it is, for the inside of a `<textarea>`. **Only what somebody typed into that form before**, as it can hold
/// characters that nobody sees.
pub struct Field<'a>(pub &'a str);

impl Show for Field<'_> {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        self.0.chars().try_for_each(|c| escape(c, f))
    }
}

impl Show for String {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        self.as_str().show(f)
    }
}

impl<T: Show + ?Sized> Show for &T {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        (**self).show(f)
    }
}

impl Show for usize {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        self.fmt(f)
    }
}

impl Show for i64 {
    fn show(&self, f: &mut Formatter) -> fmt::Result {
        self.fmt(f)
    }
}

/// Lets `format!` use what [`Show`] does.
pub struct Shown<'a, T: ?Sized>(pub &'a T);

impl<T: Show + ?Sized> Display for Shown<'_, T> {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        self.0.show(f)
    }
}

/// Whether a text has only `{}` in it. `{name}` would take a variable past the escaping.
pub const fn has_no_names(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut n = 0;
    while n < bytes.len() {
        if bytes[n] == b'{' {
            if n + 1 == bytes.len() || bytes[n + 1] != b'}' {
                return false;
            }
            n += 1;
        }
        n += 1;
    }
    true
}

/// Like `format!`, for HTML. Values may only be in the text of an element or in a quoted attribute, and
/// never in a script, a style, or as a whole address.
macro_rules! html {
    ($text:literal $(, $value:expr)* $(,)?) => {{
        const _: () = assert!($crate::web::html::has_no_names($text), "only empty braces");
        $crate::web::html::Html::made(format!($text $(, $crate::web::html::Shown(&$value))*))
    }};
}
pub(crate) use html;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_escaped_and_html_is_not() {
        let evil = "<script>alert('x')</script>\"&\u{202e}\0";
        let inner = html!("<b title=\"{}\">{}</b>", evil, 7usize);
        let text = html!("<p>{}</p>", inner).into_string();
        assert_eq!(
            text,
            "<p><b title=\"&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;&quot;&amp;\\u{202e}\\u{0}\">7</b></p>"
        );
        let command = "a\tb\r\nc\rd\u{a0}e\u{3164}<b>\0";
        assert_eq!(
            html!("{}", Lines(command)).into_string(),
            "a\tb\nc\\rd\\u{a0}e\\u{3164}&lt;b&gt;\\u{0}"
        );
        assert_eq!(
            html!("{}", Field("</textarea>\r\u{a0}")).into_string(),
            "&lt;/textarea&gt;\r\u{a0}"
        );
        assert!(has_no_names("{} a {}") && !has_no_names("{x}") && !has_no_names("{"));
    }
}
