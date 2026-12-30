//! Choose one of a few answers with the arrow keys.

use std::io::{Read as _, Write as _, stderr, stdin};

use anyhow::{Result, bail};
use nix::sys::signal::{Signal, raise};
use nix::sys::termios::{LocalFlags, SetArg, Termios, tcgetattr, tcsetattr};

use crate::output::{Color, Stream, paint};

/// The terminal gives each key at once and does not show it, until this is dropped.
struct Keys(Termios);

impl Keys {
    fn new() -> Result<Self> {
        let before = tcgetattr(stdin())?;
        let mut now = before.clone();
        now.local_flags
            .remove(LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG);
        tcsetattr(stdin(), SetArg::TCSADRAIN, &now)?;
        Ok(Self(before))
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        let _ = tcsetattr(stdin(), SetArg::TCSADRAIN, &self.0);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Up,
    Down,
    Enter,
    /// Ctrl+C.
    Stop,
    Other,
}

/// What this byte completes, after the two `before` it. An arrow key sends three.
fn key(before: [u8; 2], byte: u8) -> Key {
    match (before, byte) {
        ([0x1b, b'[' | b'O'], b'A') | (_, b'k') => Key::Up,
        ([0x1b, b'[' | b'O'], b'B') | (_, b'j') => Key::Down,
        (_, b'\r' | b'\n') => Key::Enter,
        (_, 3) => Key::Stop,
        _ => Key::Other,
    }
}

/// Ask for one of `options`, and return which. It begins at `suggested`. Only for when someone is there, as [`crate::output::ask`].
pub fn choose(question: &str, options: &[&str], suggested: usize) -> Result<usize> {
    let keys = Keys::new()?;
    let mut at = suggested;
    let mut before = [0; 2];
    let mut screen = stderr();
    writeln!(screen, "{question} (arrow keys, then Enter)")?;
    loop {
        for (n, option) in options.iter().enumerate() {
            match n == at {
                true => {
                    let line = paint(Stream::Err, Color::Cyan, &format!("> {option}"));
                    writeln!(screen, "{line}")?;
                }
                false => writeln!(screen, "  {option}")?,
            }
        }
        let pressed = loop {
            let mut byte = [0];
            if stdin().read(&mut byte)? == 0 {
                bail!("nobody answered: {question}");
            }
            let pressed = key(before, byte[0]);
            before = [before[1], byte[0]];
            if pressed != Key::Other {
                break pressed;
            }
        };
        match pressed {
            Key::Up => at = at.checked_sub(1).unwrap_or(options.len() - 1),
            Key::Down => at = (at + 1) % options.len(),
            Key::Enter => {
                // Leave one line with the answer.
                write!(screen, "\x1b[{}A\x1b[J", options.len() + 1)?;
                writeln!(screen, "{question} {}", options[at])?;
                return Ok(at);
            }
            Key::Stop => {
                drop(keys);
                raise(Signal::SIGINT)?;
                bail!("stopped");
            }
            Key::Other => {}
        }
        write!(screen, "\x1b[{}A", options.len())?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_told_apart() {
        let press = |bytes: &[u8]| -> Vec<Key> {
            let mut before = [0; 2];
            let keys = bytes.iter().map(|byte| {
                let pressed = key(before, *byte);
                before = [before[1], *byte];
                pressed
            });
            keys.filter(|key| *key != Key::Other).collect()
        };
        assert_eq!(press(b"\x1b[A\x1b[B"), [Key::Up, Key::Down]);
        // As some terminals send them.
        assert_eq!(press(b"\x1bOA\x1bOB"), [Key::Up, Key::Down]);
        assert_eq!(
            press(b"kj\r\x03"),
            [Key::Up, Key::Down, Key::Enter, Key::Stop]
        );
        // Left, right, Delete, and letters that are only a part of an arrow key.
        assert_eq!(press(b"\x1b[C\x1b[D\x1b[3~ABx1"), []);
    }
}
