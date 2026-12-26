//! Printing, and writing the files a command was asked for. `println!` panics when nobody reads the output any more, as in
//! `caravel apply site.cvl | head`, which would end a run halfway. Everything is printed
//! through here instead, and Clippy rejects `println!` and the like.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write, stderr, stdout};
use std::os::unix::fs::PermissionsExt;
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

pub fn to_stdout(line: Arguments) {
    if !SILENT.load(Ordering::Relaxed) {
        let _ = writeln!(stdout(), "{line}");
    }
}

pub fn to_stderr(line: Arguments) {
    if !SILENT.load(Ordering::Relaxed) {
        let _ = writeln!(stderr(), "{line}");
    }
}

/// Ask something on standard error, leaving the cursor after it.
pub fn prompt(text: &str) {
    let _ = write!(stderr(), "{text}");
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

/// Write a file beside its final place and rename it, so that a reader never sees half of
/// it. Not for paths that manifests declare: those go through `place`.
pub fn write_file(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let folder = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let write = || -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        let permissions = std::fs::Permissions::from_mode(mode);
        file.as_file().set_permissions(permissions)?;
        file.write_all(contents)?;
        file.persist(path)?;
        Ok(())
    };
    write().with_context(|| format!("writing {}", path.display()))
}
