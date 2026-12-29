//! A file that holds secrets while the user edits it, and is gone afterward.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;
use tempfile::TempDir;

use crate::output;

/// An editor that is back this soon without changes has probably not waited.
const TOO_QUICK: Duration = Duration::from_secs(2);

pub struct Scratch {
    path: PathBuf,
    /// Whether the user's editor is open.
    editing: Arc<AtomicBool>,
    /// A signal is ending Caravel, and deletes the file.
    ending: Arc<AtomicBool>,
    /// Deleted when dropped.
    _dir: TempDir,
}

impl Scratch {
    /// A file called `name` in a directory of its own. It is also deleted when a signal stops
    /// Caravel, as when the terminal is closed.
    pub fn new(name: &Path, contents: &str) -> Result<Scratch> {
        let dir = private_dir()?;
        let editing = Arc::new(AtomicBool::new(false));
        // Before there is anything to delete.
        let ending = Arc::new(AtomicBool::new(false));
        delete_on_signal(dir.path().to_path_buf(), editing.clone(), ending.clone())?;
        let path = dir.path().join(name);
        fs::write(&path, contents)?;
        Ok(Scratch {
            path,
            editing,
            ending,
            _dir: dir,
        })
    }

    pub fn read(&self) -> Result<String> {
        Ok(fs::read_to_string(&self.path)?)
    }

    /// Let the user change the file, which holds `before`, and return what it then holds.
    pub fn change(&self, before: &str) -> Result<String> {
        let started = Instant::now();
        self.edit()?;
        let mut edited = self.read()?;
        if edited == before && started.elapsed() < TOO_QUICK {
            complain!(
                "Your editor returned at once, so it may still be open. Graphical editors \
                 need telling to wait, as in EDITOR=\"code --wait\"."
            );
            if output::can_ask() {
                output::ask("Save your changes, then press Enter (or just press Enter to stop): ")?;
                edited = self.read()?;
            }
        }
        Ok(edited)
    }

    /// Run the user's editor on the file.
    pub fn edit(&self) -> Result<()> {
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| "vi".to_string());
        let options = if is_vim(&editor) { VIM_OPTIONS } else { "" };
        self.editing.store(true, Ordering::SeqCst);
        // The variable may hold arguments, as in "code --wait".
        let status = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("{editor} {options} \"$1\""))
            .arg("sh")
            .arg(&self.path)
            .status();
        self.editing.store(false, Ordering::SeqCst);
        // The editor may have ended because the file is gone. The other thread says how Caravel ends.
        while self.ending.load(Ordering::SeqCst) {
            std::thread::park();
        }
        if !status
            .with_context(|| format!("running {editor}"))?
            .success()
        {
            bail!("the editor failed, so nothing was changed");
        }
        Ok(())
    }
}

/// A directory only this user can enter, preferably in memory.
fn private_dir() -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder
        .prefix("caravel-secret-")
        .permissions(fs::Permissions::from_mode(0o700));
    let shm = Path::new("/dev/shm");
    if shm.is_dir()
        && let Ok(dir) = builder.tempdir_in(shm)
    {
        return Ok(dir);
    }
    Ok(builder.tempdir()?)
}

fn delete_on_signal(dir: PathBuf, editing: Arc<AtomicBool>, ending: Arc<AtomicBool>) -> Result<()> {
    let mut signals = Signals::new([SIGHUP, SIGINT, SIGQUIT, SIGTERM])?;
    std::thread::spawn(move || {
        for signal in signals.forever() {
            // Typed in the editor, which gets it too and decides what it means.
            if matches!(signal, SIGINT | SIGQUIT) && editing.load(Ordering::SeqCst) {
                continue;
            }
            ending.store(true, Ordering::SeqCst);
            // Again if a file was being written there just now.
            for _ in 0..10 {
                if fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                    break;
                }
            }
            std::process::exit(128 + signal);
        }
    });
    Ok(())
}

/// Keeps Vim from leaving copies elsewhere: no swap file, history, undo file or backup.
const VIM_OPTIONS: &str = "-n -i NONE -c 'set noundofile nobackup nowritebackup'";

/// Whether `editor` is Vim or Neovim. `vi` often is, but can be another program that does not
/// know Vim's options.
fn is_vim(editor: &str) -> bool {
    let program = editor.split_whitespace().next().unwrap_or_default();
    let name = Path::new(program).file_name().and_then(|n| n.to_str());
    // Debian has `vim.basic` and `vim.tiny`, and `editor` for the system's default.
    if !name.is_some_and(|n| n.starts_with("vi") || n.starts_with("nvim") || n == "editor") {
        return false;
    }
    Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|out| {
            let version = String::from_utf8_lossy(&out.stdout);
            version.starts_with("VIM") || version.starts_with("NVIM")
        })
}
