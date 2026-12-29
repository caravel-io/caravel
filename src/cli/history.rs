//! `caravel history`: the old versions of files that Caravel replaced or deleted.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_devkit::file::{Replacement, group_name, user_name};
use clap::{Args, Subcommand};
use nix::unistd::Uid;
use serde::Serialize;

use super::Format;
use crate::config;
use crate::history::{self, History, How, Kept};
use crate::output;
use crate::place::Place;
use crate::resource::common::{clean, parse_mode, sha256_hex};
use crate::state::{self, Lock};
use crate::time::with_date;

pub const HELP: &str = "Show the old versions of files that Caravel replaced or deleted, newest first.

  sudo caravel history                      everything
  sudo caravel history /etc/ssh             a file, or all files in a folder
  sudo caravel history restore 3f1c2ab9     put one back

Each line has the time, the start of the hash of the content, the mode, the owner and group, the size
in bytes, the path, and what replaced it. The hash is also in the reports of runs, as the `old` value
of `content`.

Old versions stay on this machine, and only root can read them. They may hold passwords. `[history]` in /etc/caravel/config.toml sets for how long, and how much.";

const RESTORE: &str = "Put back an old version of a file, with its owner, group and mode.

What is there now is kept first, so that you can go back again. If a manifest manages the file, change
that too: its next run would undo this.";

/// How many characters of a hash to show, and the fewest to accept.
const SHOWN: usize = 12;
const FEWEST: usize = 4;

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Command {
    #[command(subcommand)]
    restore: Option<Restore>,
    /// Only this file, or the files in this folder
    path: Option<PathBuf>,
    /// How to print
    #[arg(long, value_enum, default_value = "text")]
    output: Format,
}

#[derive(Subcommand)]
enum Restore {
    /// Put back an old version of a file
    #[command(long_about = RESTORE)]
    Restore {
        /// The hash of its content, or the start of it
        hash: String,
        /// Which file, if several had this content
        path: Option<PathBuf>,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command.restore {
        Some(Restore::Restore { hash, path }) => restore(&hash, path.as_deref())?,
        None => list(command.path.as_deref(), command.output)?,
    }
    Ok(true)
}

/// `path` as the history has it.
fn named(path: &Path) -> Result<PathBuf> {
    let path = clean(&std::path::absolute(path)?);
    // Its folders may be gone too, so go by the first one that is in a folder that is there.
    for there in path.ancestors() {
        match Place::find(there) {
            Ok(place) if place.has_parent() => {
                let mut real = place.real();
                real.extend(path.strip_prefix(there)?);
                return Ok(real);
            }
            Ok(_) => {}
            // What is there now may be impossible to reach, which does not matter here.
            Err(_) => break,
        }
    }
    Ok(path)
}

/// Say whose history this is, as that of root is what most look for.
fn whose() -> &'static str {
    match Uid::effective().is_root() {
        true => "",
        false => " in your own history; use sudo for that of root",
    }
}

#[derive(Serialize)]
struct Shown<'a> {
    #[serde(flatten)]
    kept: &'a Kept,
    owner: String,
    group: String,
}

fn list(path: Option<&Path>, format: Format) -> Result<()> {
    let state = state::dir()?;
    let mut kept = history::read(&state, config::read()?.history())?;
    let path = path.map(named).transpose()?;
    if let Some(path) = &path {
        kept.retain(|k| k.path.starts_with(path));
    }
    kept.reverse();
    if let Format::Json = format {
        let shown = kept.iter().map(|kept| Shown {
            kept,
            owner: user_name(kept.uid),
            group: group_name(kept.gid),
        });
        let text = serde_json::to_string_pretty(&shown.collect::<Vec<_>>())?;
        return output::data(format!("{text}\n").as_bytes());
    }
    for kept in &kept {
        say!("{}", line(kept));
    }
    match path {
        Some(path) if kept.is_empty() => {
            complain!("nothing is kept of {}{}", path.display(), whose())
        }
        None if kept.is_empty() => complain!("nothing is kept{}", whose()),
        _ => {}
    }
    Ok(())
}

fn line(kept: &Kept) -> String {
    let hash = match &kept.sha256 {
        Some(hash) => short(hash),
        None => "(too large)",
    };
    let how = match kept.how {
        How::Replaced => "replaced",
        How::Deleted => "deleted",
        How::Restored => "replaced by a restore",
    };
    let at = (kept.declared.as_ref()).map_or(String::new(), |at| format!(" at {at}"));
    format!(
        "{}  {hash:SHOWN$}  {} {} {}  {}  {}  ({how}{at})",
        with_date(kept.time),
        kept.mode,
        user_name(kept.uid),
        group_name(kept.gid),
        kept.size,
        // Whoever named the file could otherwise make it look like a line of its own.
        kept.path.display().to_string().replace('\n', "\\n"),
    )
}

fn short(hash: &str) -> &str {
    hash.get(..SHOWN).unwrap_or(hash)
}

/// The newest of `kept` that `hash` is the start of, if that is one content and one file.
fn choose<'a>(kept: &'a [Kept], hash: &str, path: Option<&Path>) -> Result<&'a Kept> {
    let hash = hash.to_ascii_lowercase();
    if hash.len() < FEWEST || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("give at least the first {FEWEST} characters of a hash that `caravel history` shows");
    }
    let fits = |k: &&Kept| {
        let same = k.sha256.as_ref().is_some_and(|s| s.starts_with(&hash));
        same && path.is_none_or(|path| k.path == path)
    };
    let found: Vec<&Kept> = kept.iter().filter(fits).collect();
    let Some(last) = found.last().copied() else {
        let of = path.map(|p| format!(" of {}", p.display()));
        let of = of.unwrap_or_default();
        bail!("no version{of} with the hash {hash} is kept{}", whose());
    };
    let all = |what: &dyn Fn(&Kept) -> String| {
        let mut all: Vec<String> = found.iter().map(|k| what(k)).collect();
        all.sort();
        all.dedup();
        all
    };
    let hashes = all(&|k| k.sha256.clone().unwrap_or_default());
    if hashes.len() > 1 {
        bail!("{hash} is the start of several: {}", hashes.join(", "));
    }
    let paths = all(&|k| k.path.display().to_string());
    if paths.len() > 1 {
        bail!(
            "several files had this content; name one after the hash: {}",
            paths.join(", ")
        );
    }
    Ok(last)
}

fn restore(hash: &str, path: Option<&Path>) -> Result<()> {
    let state = state::dir()?;
    let limits = config::read()?.history();
    let path = path.map(named).transpose()?;
    // Before the lock, which would make a folder even if there is nothing to restore.
    choose(&history::read(&state, limits)?, hash, path.as_deref())?;
    let _lock = Lock::take(&state, "a file is being restored")?;
    let all = history::read(&state, limits)?;
    let kept = choose(&all, hash, path.as_deref())?;
    let (path, sha256) = (kept.path.display(), kept.sha256.as_deref());
    let sha256 = sha256.context("its content is not kept")?;
    let content = history::content(&state, sha256)?;
    let mode = parse_mode(&kept.mode)?;

    let place = Place::find(&kept.path)?;
    if !place.has_parent() {
        let folder = kept.path.parent().unwrap_or(Path::new("/"));
        bail!("the folder {} is gone; make it first", folder.display());
    }
    let meta = place.lstat()?;
    if meta.as_ref().is_some_and(|m| !m.is_file()) {
        bail!("{path} is not a file any more; move away what is there now");
    }
    let what = format!("{path} ({}, from {})", short(sha256), with_date(kept.time));
    if is_as(&place, kept, sha256)? {
        say!("unchanged: {what}");
    } else {
        let history = History::open(&state, limits, None);
        let old = Replacement {
            uid: Some(kept.uid),
            gid: Some(kept.gid),
            mode: Some(mode),
            validate: None,
            sensitive: false,
            edits: false,
        };
        old.put(&place, meta.as_ref(), &*content, || {
            history.keep(&place, How::Restored);
        })?;
        say!("restored: {what}");
    }
    if let Some((manifest, at)) = history::manager(&state, &kept.path)? {
        say!(
            "{} manages this file, at {at}, so its next run will undo this",
            manifest.display()
        );
    }
    Ok(())
}

/// Whether the file is like `kept` already.
fn is_as(place: &Place, kept: &Kept, sha256: &str) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let Some((meta, content)) = place.read()? else {
        return Ok(false);
    };
    let mode = format!("{:04o}", meta.mode() & 0o7777);
    Ok(
        (meta.uid(), meta.gid(), mode) == (kept.uid, kept.gid, kept.mode.clone())
            && sha256_hex(&content) == sha256,
    )
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;

    use super::*;

    fn kept(path: &str, sha256: &str) -> Kept {
        Kept {
            time: OffsetDateTime::UNIX_EPOCH,
            path: path.into(),
            sha256: Some(sha256.into()),
            size: 1,
            uid: 0,
            gid: 0,
            mode: "0644".into(),
            how: How::Replaced,
            run: None,
            manifest: None,
            declared: None,
        }
    }

    #[test]
    fn a_hash_names_one_version_of_one_file() {
        let all = [
            kept("/a", "aaaa11"),
            kept("/a", "aaaa22"),
            kept("/b", "aaaa22"),
            kept("/c", "bbbb33"),
            Kept {
                mode: "0600".into(),
                ..kept("/c", "bbbb33")
            },
        ];
        let error = |hash, path: Option<&str>| {
            let found = choose(&all, hash, path.map(Path::new));
            found.err().map(|e| e.to_string()).unwrap_or_default()
        };
        // The newest, if only the owner or mode differ.
        assert_eq!(choose(&all, "BBBB", None).unwrap().mode, "0600");
        assert!(error("aaaa", None).contains("several: aaaa11, aaaa22"));
        assert!(error("aaaa2", None).contains("name one after the hash: /a, /b"));
        assert_eq!(error("aaaa2", Some("/b")), "");
        assert!(error("bbbb", Some("/b")).starts_with("no version of /b"));
        for wrong in ["", "aaa", "../../etc/passwd", "zzzz"] {
            assert!(error(wrong, None).contains("at least"), "{wrong}");
        }
    }
}
