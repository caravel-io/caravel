//! The lines that `FileBlock` of the extras puts around a block in a file. Whatever adds lines to a file has to
//! know them, as a line inside a block is taken out again.

/// A line that `FileBlock` puts around a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Marker {
    Begin,
    End,
}

const MANAGED: &str = ", managed by Caravel";

impl Marker {
    pub fn word(self) -> &'static str {
        match self {
            Self::Begin => "BEGIN",
            Self::End => "END",
        }
    }

    /// The text for the block called `name`, to put in a comment.
    pub fn text(self, name: &str) -> String {
        format!("{} {name}{MANAGED}", self.word())
    }

    /// Which marker is in `line`, whatever the comment around it, and the name of its block.
    pub fn find(line: &[u8]) -> Option<(Self, String)> {
        let line = String::from_utf8_lossy(line);
        let (start, _) = line.split_once(MANAGED)?;
        let mut words = start.split_whitespace().rev();
        let (name, word) = (words.next()?, words.next()?);
        let mut both = [Self::Begin, Self::End].into_iter();
        let marker = both.find(|m| word.ends_with(m.word()))?;
        Some((marker, name.to_string()))
    }
}

/// The block that line `at` is in, counted from 0: its first line, and the one after it. A line that
/// is added before the first line of a block, or after its last, is not in it.
pub fn block_around(lines: &[&[u8]], at: usize) -> Option<(usize, usize)> {
    let marker = |(i, line): (usize, &&[u8])| Some((i, Marker::find(line)?.0));
    let (above, below) = lines.split_at_checked(at)?;
    let last = above.iter().enumerate().rev().find_map(marker);
    let next = below.iter().enumerate().find_map(marker);
    match (last, next) {
        (Some((begin, Marker::Begin)), Some((end, Marker::End))) => Some((begin, at + end + 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_block_around_a_line() {
        let text = b"a\n# BEGIN b, managed by Caravel\nx\n<!-- END b, managed by Caravel -->\nz\n";
        let lines: Vec<&[u8]> = text.split_inclusive(|b| *b == b'\n').collect();
        let around: Vec<_> = (0..=6).map(|at| block_around(&lines, at)).collect();
        let inside = Some((1, 4));
        assert_eq!(around, [None, None, inside, inside, None, None, None]);
        assert_eq!(Marker::find(b"BEGIN of the list"), None);
        let begin = Marker::Begin.text("b");
        assert_eq!(
            Marker::find(begin.as_bytes()),
            Some((Marker::Begin, "b".into()))
        );
    }
}
