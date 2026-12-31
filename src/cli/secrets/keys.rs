//! `caravel secrets key`: the key of this machine, and that of the person at it.
//!
//! Only the public key goes to standard output, without a label unless it is a terminal, so that it can
//! be piped into `caravel secrets host add`. Where the private one is goes to standard error.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};

use crate::cli::Format;
use crate::output;
use crate::secrets;

const CREATE: &str = "Make a key, and print its public half.

  caravel secrets key create                for you, in ~/.config/caravel/key.txt
  sudo caravel secrets key create --host    for this machine, in /etc/caravel/key.txt

A key has two halves. The private one opens secrets: it stays in that file, readable only by its
owner, and is never printed. The public one can only encrypt, so you can send it to anyone.

A new key opens nothing. Add it to a project with `caravel secrets global add NAME KEY`, or
`caravel secrets host add NAME KEY` for a machine, and then `caravel secrets rekey` gives it access.

For a machine that is not there yet, such as one that a script will set up, --key-file puts the key
in another file. Bring that to the machine as /etc/caravel/key.txt, with mode 0600:

  caravel secrets key create --host --key-file web7.key

If there is a key already, it is kept, and its public half is printed. To make a new one, move the
old file away first.";

const SHOW: &str = "Print the public half of a key.

  caravel secrets key show                  yours
  sudo caravel secrets key show --host      that of this machine

Only the key itself goes to standard output, so that you can add a host in one step:

  ssh root@web1 caravel secrets key show --host | caravel secrets host add web1 -";

#[derive(Subcommand)]
pub enum Command {
    /// Make a key for yourself or for this machine, and print its public half
    #[command(long_about = CREATE)]
    Create {
        #[command(flatten)]
        whose: Whose,
        /// Put the key in this file instead
        #[arg(long, value_name = "FILE")]
        key_file: Option<PathBuf>,
    },
    /// Print the public half of your key, or of the one of this machine
    #[command(long_about = SHOW)]
    Show {
        #[command(flatten)]
        whose: Whose,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
        /// Read the key from this file instead
        #[arg(long, value_name = "FILE")]
        key_file: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct Whose {
    /// The key of this machine and not yours. Needs root
    #[arg(long)]
    host: bool,
}

impl Whose {
    fn path(&self) -> Result<PathBuf> {
        match self.host {
            true => secrets::host_key_file(),
            false => secrets::user_key_file().context("no home directory; use --key-file"),
        }
    }
}

pub fn run(command: Command) -> Result<()> {
    match command {
        Command::Create { whose, key_file } => create(&whose, key_file),
        Command::Show {
            whose,
            output,
            key_file,
        } => show(&whose, output, key_file),
    }
}

/// The public key in `path`, making the key first if there is none.
fn ensure(path: &Path) -> Result<String> {
    if let Some(key) = read(path)? {
        complain!("private key: {} (already there)", path.display());
        return key.into_iter().next().context("the key file is empty");
    }
    let public = secrets::generate_key_file(path)?;
    complain!("private key: {} (keep it safe)", path.display());
    Ok(public)
}

/// The public halves of the keys in a file, if there is one.
fn read(path: &Path) -> Result<Option<Vec<String>>> {
    match secrets::read_identities(path) {
        Ok(keys) => Ok(Some(
            keys.iter().map(|k| k.to_public().to_string()).collect(),
        )),
        Err(e) if is(&e, ErrorKind::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

fn is(error: &anyhow::Error, kind: ErrorKind) -> bool {
    (error.downcast_ref::<std::io::Error>()).is_some_and(|e| e.kind() == kind)
}

fn create(whose: &Whose, key_file: Option<PathBuf>) -> Result<()> {
    let path = key_file.map_or_else(|| whose.path(), Ok)?;
    let public = ensure(&path).map_err(|e| {
        let host = secrets::host_key_file().is_ok_and(|host| host == path);
        match host && is(&e, ErrorKind::PermissionDenied) {
            true => e.context("the key of a machine belongs to root; run this as root"),
            false => e,
        }
    })?;
    if output::on_terminal() {
        say!("public key:  {public}");
        return Ok(());
    }
    output::data(format!("{public}\n").as_bytes())
}

fn show(whose: &Whose, format: Format, key_file: Option<PathBuf>) -> Result<()> {
    let path = key_file.map_or_else(|| whose.path(), Ok)?;
    let keys = read(&path).map_err(|e| match is(&e, ErrorKind::PermissionDenied) {
        true => e.context("only its owner can read this key, which for a machine is root"),
        false => e,
    })?;
    let Some(keys) = keys.filter(|keys| !keys.is_empty()) else {
        let host = if whose.host { " --host" } else { "" };
        bail!(
            "no key in {}; `caravel secrets key create{host}` makes one",
            path.display()
        );
    };
    if matches!(format, Format::Json) {
        let keys: Vec<_> = (keys.iter())
            .map(|public| serde_json::json!({ "file": path, "public_key": public }))
            .collect();
        return output::data(format!("{}\n", serde_json::to_string_pretty(&keys)?).as_bytes());
    }
    if output::on_terminal() {
        complain!("the key in {}:", path.display());
    }
    output::data(format!("{}\n", keys.join("\n")).as_bytes())
}
