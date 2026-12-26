//! Printing, and writing the files a command was asked for.
//!
//! `println!` panics when nobody reads the output any more, as in `caravel apply site.cvl |
//! head`, which would end a run halfway. Everything is printed through here instead, and
//! Clippy rejects `println!` and the like.

use std::fmt::Arguments;
use std::fs;
use std::io::{ErrorKind, IsTerminal, Write, stderr, stdin, stdout};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};

/// Like `println!`, but carries on if the line cannot be written.
macro_rules! say {
    ($($arg:tt)*) => { $crate::output::to_stdout(format_args!($($arg)*)) };
}

/// Like `eprintln!`, but carries on if the line cannot be written.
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
static NO_COLOUR: AtomicBool = AtomicBool::new(false);

/// Keep standard output for [`data`]: [`say!`] prints to standard error, and [`step`] nothing.
pub fn data_only() {
    DATA_ONLY.store(true, Ordering::Relaxed);
}

/// Never print colours, not even on a terminal.
pub fn no_colour() {
    NO_COLOUR.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
pub enum Stream {
    Out,
    Err,
}

#[derive(Clone, Copy)]
pub enum Colour {
    Dim,
    Bold,
    Red,
    Green,
    Yellow,
    Cyan,
}

/// Whether the output is read on a terminal, and not kept in a file or read by a program.
pub fn on_terminal() -> bool {
    !DATA_ONLY.load(Ordering::Relaxed) && stdout().is_terminal()
}

/// Colour `text`, if `stream` is a terminal and nobody asked for no colours. The variables are
/// those that other programs use: see <https://no-color.org>.
pub fn paint(stream: Stream, colour: Colour, text: &str) -> String {
    let terminal = match stream {
        Stream::Out if !DATA_ONLY.load(Ordering::Relaxed) => on_terminal(),
        _ => stderr().is_terminal(),
    };
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let plain = NO_COLOUR.load(Ordering::Relaxed)
        || set("NO_COLOR").is_some()
        || set("TERM").is_some_and(|t| t == "dumb");
    if !terminal || plain || text.is_empty() {
        return text.to_string();
    }
    let code = match colour {
        Colour::Dim => "2",
        Colour::Bold => "1",
        Colour::Red => "1;31",
        Colour::Green => "1;32",
        Colour::Yellow => "1;33",
        Colour::Cyan => "36",
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}

/// The start of an error message.
pub fn error() -> String {
    paint(Stream::Err, Colour::Red, "error:")
}

/// The start of a warning.
pub fn warning() -> String {
    paint(Stream::Err, Colour::Yellow, "warning:")
}

/// Print a line about a run, unless standard output is for its report.
pub fn note(text: &str) {
    if !DATA_ONLY.load(Ordering::Relaxed) {
        to_stdout(format_args!("{text}"));
    }
}

/// Print what became of a resource, after its status.
pub fn step(colour: Colour, status: &str, text: &str) {
    let status = paint(Stream::Out, colour, &format!("{status}:"));
    note(&format!("{status} {text}"));
}

/// Print what stopped a run. It goes where the steps go, so that a saved log has it too.
pub fn failure(text: &str) {
    let status = paint(Stream::Out, Colour::Red, "failed:");
    to_stdout(format_args!("{status} {text}"));
}

pub fn to_stdout(line: Arguments) {
    if DATA_ONLY.load(Ordering::Relaxed) {
        to_stderr(line);
    } else if !SILENT.load(Ordering::Relaxed) {
        let _ = writeln!(stdout(), "{line}");
    }
}

pub fn to_stderr(line: Arguments) {
    if !SILENT.load(Ordering::Relaxed) {
        let _ = writeln!(stderr(), "{line}");
    }
}

/// Print a question on standard error, leaving the cursor after it.
fn prompt(text: &str) {
    let _ = write!(stderr(), "{text}");
}

/// Ask something and return the answer. Only for when someone is there: see [`can_ask`].
pub fn ask(question: &str) -> Result<String> {
    prompt(question);
    let mut answer = String::new();
    stdin().read_line(&mut answer)?;
    Ok(answer)
}

/// Whether someone can answer a question.
pub fn can_ask() -> bool {
    stdin().is_terminal()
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
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = || -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        let permissions = fs::Permissions::from_mode(mode);
        file.as_file().set_permissions(permissions)?;
        file.write_all(contents)?;
        file.persist(path)?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", path.display()))
}
