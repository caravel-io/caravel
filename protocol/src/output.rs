//! Printing, and writing the files a command was asked for.
//!
//! `println!` panics when nobody reads the output any more, as in `caravel apply site.cvl |
//! head`, which would end a run halfway. Everything is printed through here instead, and
//! Clippy rejects `println!` and the like.

use std::fmt::Arguments;
use std::fs;
use std::io::{BufRead as _, BufReader, ErrorKind, IsTerminal, Write, stderr, stdin, stdout};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};

/// Like `println!`, but carries on if the line cannot be written.
#[macro_export]
macro_rules! say {
    ($($arg:tt)*) => { $crate::output::to_stdout(format_args!($($arg)*)) };
}

/// Like `eprintln!`, but carries on if the line cannot be written.
#[macro_export]
macro_rules! complain {
    ($($arg:tt)*) => { $crate::output::to_stderr(format_args!($($arg)*)) };
}

static SILENT: AtomicBool = AtomicBool::new(false);

/// Stop [`say!`] and [`complain!`] from printing in this process. For tests that call the
/// library: the test harness only captures `println!`.
pub fn silence() {
    SILENT.store(true, Ordering::Relaxed);
}

/// Whether standard output is for data, such as JSON, so that nothing else may be printed there.
static DATA_ONLY: AtomicBool = AtomicBool::new(false);
static NO_COLOR: AtomicBool = AtomicBool::new(false);

/// Keep standard output for [`data`]: [`say!`] prints to standard error, and [`step`] nothing.
pub fn data_only() {
    DATA_ONLY.store(true, Ordering::Relaxed);
}

/// Never print colors, not even on a terminal.
pub fn no_color() {
    NO_COLOR.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Clone, Copy)]
pub enum Color {
    Dim,
    Bold,
    Red,
    Green,
    /// Only for warnings.
    Yellow,
    /// Checking, and what would change.
    Blue,
    Cyan,
}

/// The codes of [`Color`], in its order, and the one that ends a color.
const COLORS: [&str; 8] = ["2", "1", "1;31", "1;32", "1;33", "1;34", "36", "0"];

/// Whether the output is read on a terminal, and not kept in a file or read by a program.
pub fn on_terminal() -> bool {
    !DATA_ONLY.load(Ordering::Relaxed) && stdout().is_terminal()
}

/// Color `text`, if `stream` is a terminal and nobody asked for no colors. The variables are
/// those that other programs use: see <https://no-color.org>.
pub fn paint(stream: Stream, color: Color, text: &str) -> String {
    let terminal = match stream {
        Stream::Out if !DATA_ONLY.load(Ordering::Relaxed) => on_terminal(),
        _ => stderr().is_terminal(),
    };
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let plain = NO_COLOR.load(Ordering::Relaxed)
        || set("NO_COLOR").is_some()
        || set("TERM").is_some_and(|t| t == "dumb");
    if !terminal || plain || text.is_empty() {
        return text.to_string();
    }
    let code = COLORS[color as usize];
    format!("\x1b[{code}m{text}\x1b[0m")
}

/// The start of an error message.
pub fn error() -> String {
    paint(Stream::Err, Color::Red, "error:")
}

/// The start of a warning.
pub fn warning() -> String {
    paint(Stream::Err, Color::Yellow, "warning:")
}

/// Print a line about a run, unless standard output is for its report.
pub fn note(text: &str) {
    if !DATA_ONLY.load(Ordering::Relaxed) {
        to_stdout(format_args!("{text}"));
    }
}

/// Print what became of a resource, after its status.
pub fn step(color: Color, status: &str, text: &str) {
    let status = paint(Stream::Out, color, &format!("{status}:"));
    note(&format!("{status} {text}"));
}

/// Print a diff in color, as made by `caravel_devkit::file::diff`.
pub fn diff(text: &str) {
    let is_diff = text.starts_with("--- ");
    for (number, line) in text.lines().enumerate() {
        let color = match line.chars().next().filter(|_| is_diff) {
            Some(_) if number < 2 => Some(Color::Bold),
            Some('@') => Some(Color::Cyan),
            Some('-') => Some(Color::Red),
            Some('+') => Some(Color::Green),
            _ => None,
        };
        match color {
            Some(color) => say!("{}", paint(Stream::Out, color, line)),
            None => say!("{line}"),
        }
    }
}

/// Print what stopped a run. It goes where the steps go, so that a saved log has it too.
pub fn failure(text: &str) {
    let status = paint(Stream::Out, Color::Red, "failed:");
    to_stdout(format_args!("{status} {text}"));
}

/// `text` with control characters written out, such as `\u{1b}`, except in the colors of
/// [`paint`]. A name, a file or the output of a command could otherwise move the cursor, and
/// change what a line above it seems to say.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut left = text;
    while let Some(c) = left.chars().next() {
        let color = COLORS.iter().filter(|_| c == '\x1b').find(|code| {
            let rest = left
                .strip_prefix("\x1b[")
                .and_then(|l| l.strip_prefix(*code));
            rest.is_some_and(|rest| rest.starts_with('m'))
        });
        let length = match color {
            Some(code) => "\x1b[m".len() + code.len(),
            None => c.len_utf8(),
        };
        // Those that turn text around are not control characters to Unicode.
        let turns = matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
        if color.is_none() && (c.is_control() && !matches!(c, '\n' | '\t') || turns) {
            out.extend(c.escape_default());
        } else {
            out.push_str(&left[..length]);
        }
        left = &left[length..];
    }
    out
}

pub fn to_stdout(line: Arguments) {
    if DATA_ONLY.load(Ordering::Relaxed) {
        to_stderr(line);
    } else if !SILENT.load(Ordering::Relaxed) {
        let _ = writeln!(stdout(), "{}", clean(&line.to_string()));
    }
}

pub fn to_stderr(line: Arguments) {
    if !SILENT.load(Ordering::Relaxed) {
        let _ = writeln!(stderr(), "{}", clean(&line.to_string()));
    }
}

/// Print a question on standard error, leaving the cursor after it.
fn prompt(text: &str) {
    let _ = write!(stderr(), "{}", clean(text));
}

/// Ask something and return the answer. Only for when someone is there: see [`can_ask`].
pub fn ask(question: &str) -> Result<String> {
    prompt(question);
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    Ok(answer)
}

/// Ask a question with the answer yes or no. `default` is for whoever only presses Enter.
pub fn agrees(question: &str, default: bool) -> Result<bool> {
    Ok(is_yes(&ask(question)?, default))
}

/// What an answer means. The end of the input is none, so it is a no, as is what nobody understands.
pub fn is_yes(answer: &str, default: bool) -> bool {
    match answer.trim().to_lowercase().as_str() {
        "" => default && !answer.is_empty(),
        "y" | "yes" => true,
        _ => false,
    }
}

/// Ask on the terminal itself, for a command that reads something else from its input.
pub fn ask_on_terminal(question: &str) -> Result<String> {
    let mut terminal = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("nobody is there to ask")?;
    terminal.write_all(clean(question).as_bytes())?;
    let mut answer = String::new();
    BufReader::new(terminal).read_line(&mut answer)?;
    Ok(answer)
}

/// Whether someone can answer a question.
pub fn can_ask() -> bool {
    stdin().is_terminal()
}

/// Whether nobody can see this character, or it turns the direction of the text. Control characters are apart from these.
pub fn is_hidden(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Whether this shows as nothing or as a space, and is none. Some of these are right in a name or in an emoji, so only text that has to be
/// exactly what it looks like, such as a command, shows them written out.
pub fn is_blank(c: char) -> bool {
    c.is_whitespace() && !matches!(c, ' ' | '\n' | '\t')
        || matches!(c, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{2800}'
            | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}')
}

/// Text from somewhere else, made safe for a terminal and a log: on one line, without anything that
/// moves the cursor, changes colors or reverses the direction of the text, and not endless.
pub fn plain(text: &str, most: usize) -> String {
    let mut plain = String::new();
    for (n, c) in text.chars().enumerate() {
        if n == most {
            plain += "...";
            break;
        }
        match c {
            '\n' | '\t' | '\r' => plain.push(' '),
            c if c.is_control() || is_hidden(c) => plain.extend(c.escape_default()),
            c => plain.push(c),
        }
    }
    plain
}

/// Print what a command was run for. A reader that has seen enough is fine; anything else,
/// such as a full disk, is an error.
pub fn data(bytes: &[u8]) -> Result<()> {
    let mut out = stdout();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e).context("writing the output"),
        _ => Ok(()),
    }
}

/// Print this as JSON, for `--output json`.
pub fn json(value: &impl serde::Serialize) -> Result<()> {
    data(format!("{}\n", serde_json::to_string_pretty(value)?).as_bytes())
}

/// How long something took, for people.
pub fn duration(ms: u64) -> String {
    match ms {
        ms if ms < 1000 => format!("{ms} ms"),
        ms if ms < 60_000 => format!("{:.1} s", ms as f64 / 1000.0),
        ms => format!("{} min {} s", ms / 60_000, ms / 1000 % 60),
    }
}

/// `path` as seen from the working directory, if it is in there.
pub fn shown(path: &Path) -> std::path::Display<'_> {
    let here = std::env::current_dir().and_then(|here| here.canonicalize());
    let below = here.ok().and_then(|here| path.strip_prefix(here).ok());
    below.unwrap_or(path).display()
}

/// Create a file that must not exist yet, and the folders it is in.
pub fn create_file(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .and_then(|mut file| file.write_all(contents))
        .with_context(|| format!("writing {}", path.display()))
}

/// Write a file beside its final place and rename it, so that a reader never sees half of
/// it. Not for paths that manifests declare: those go through `place`.
pub fn write_file(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    put(path, contents, mode, None)
}

/// The same for a file that keeps its owner, group and mode. One that is new gets `mode`, and belongs to whoever has the
/// folder, so that `sudo` leaves nothing of root in somebody's project.
pub fn replace_file(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let old = fs::metadata(path).ok();
    let mode = old.as_ref().map_or(mode, |m| m.mode() & 0o7777);
    let like = old.or_else(|| fs::metadata(folder_of(path)).ok());
    put(path, contents, mode, like.map(|m| (m.uid(), m.gid())))
}

fn folder_of(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn put(path: &Path, contents: &[u8], mode: u32, owner: Option<(u32, u32)>) -> Result<()> {
    let folder = folder_of(path);
    let write = || -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        // Before it has its name, as whoever owns the folder could then put a link there.
        let new = file.as_file().metadata()?;
        if let Some((uid, gid)) = owner.filter(|owner| *owner != (new.uid(), new.gid())) {
            match fchown(file.as_file(), Some(uid), Some(gid)) {
                // Someone without root who may write to the folder of another user.
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {}
                done => done?,
            }
        }
        let permissions = fs::Permissions::from_mode(mode);
        file.as_file().set_permissions(permissions)?;
        file.write_all(contents)?;
        // Or a power cut could leave an empty file behind.
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clear_yes_is_one() {
        for (answer, default, yes) in [
            ("y\n", false, true),
            ("Yes\n", false, true),
            ("\n", false, false),
            ("\n", true, true),
            ("", true, false),
            ("n\n", true, false),
            ("yellow\n", true, false),
        ] {
            assert_eq!(is_yes(answer, default), yes, "{answer:?}");
        }
    }

    #[test]
    fn text_of_others_cannot_play_tricks() {
        assert_eq!(plain("a\x1b[2J\nb\u{9b}1m", 99), "a\\u{1b}[2J b\\u{9b}1m");
        assert_eq!(plain("\u{202e}gpj.x", 99), "\\u{202e}gpj.x");
        assert_eq!(plain("héllo", 99), "héllo");
        assert_eq!(plain("abcdef", 3), "abc...");
    }

    #[test]
    fn only_our_own_colors_reach_the_terminal() {
        for code in COLORS {
            let text = format!("\x1b[{code}mtext\x1b[0m\n\tüß");
            assert_eq!(clean(&text), text);
        }
        for (text, shown) in [
            ("a\x1b[2Jb", "a\\u{1b}[2Jb"),
            ("\x1b[8mhidden", "\\u{1b}[8mhidden"),
            ("\x1b[1;31;8m", "\\u{1b}[1;31;8m"),
            ("a\rb\x07\u{9b}1A", "a\\rb\\u{7}\\u{9b}1A"),
            ("ab\u{202e}dc", "ab\\u{202e}dc"),
            ("\x1b", "\\u{1b}"),
        ] {
            assert_eq!(clean(text), shown);
        }
    }
}
