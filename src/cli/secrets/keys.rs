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

  caravel secrets key create --admin        for you, in ~/.config/caravel/key.txt
  sudo caravel secrets key create --host    for this machine, in /etc/caravel/key.txt

A key has two halves. The private one opens secrets: it stays in that file, readable only by its
owner, and is never printed. The public one can only encrypt, so you can send it to anyone. An
admin gives it access with `caravel secrets host add` or `caravel secrets admin add`.

If there is a key already, it is kept, and its public half is printed. To make a new one, move the
old file away first.";

const SHOW: &str = "Print the public half of a key.

  caravel secrets key show --admin          yours
  sudo caravel secrets key show --host      that of this machine

Without either, it prints all that you can read. Only the key itself goes to standard output, so an
admin can add a host in one step:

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
    /// The key of a person, who can then read and change every secret
    #[arg(long, conflicts_with = "host")]
    admin: bool,
    /// The key of this machine, which can then read its own secrets. Needs root
    #[arg(long)]
    host: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Admin,
    Host,
}

impl Owner {
    fn path(self) -> Result<PathBuf> {
        match self {
            Self::Admin => secrets::user_key_file().context("no home directory; use --key-file"),
            Self::Host => secrets::host_key_file(),
        }
    }
}

impl Whose {
    fn given(&self) -> Option<Owner> {
        match (self.admin, self.host) {
            (true, _) => Some(Owner::Admin),
            (_, true) => Some(Owner::Host),
            _ => None,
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
pub fn ensure(path: &Path) -> Result<String> {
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
    let owner = whose.given();
    let path = match (key_file, owner) {
        (Some(path), _) => path,
        (None, Some(owner)) => owner.path()?,
        (None, None) => ask()?.path()?,
    };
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

/// A wrong guess would make a key in a place where nothing looks for it.
fn ask() -> Result<Owner> {
    if !output::can_ask() {
        bail!("say whose key it is: --admin for yours, or --host for that of this machine");
    }
    let answer = output::ask("A key for you as an admin, or for this machine? [admin/host] ")?;
    match answer.trim().to_lowercase().as_str() {
        "a" | "admin" => Ok(Owner::Admin),
        "h" | "host" => Ok(Owner::Host),
        _ => bail!("no key was made; answer `admin` or `host`"),
    }
}

fn show(whose: &Whose, format: Format, key_file: Option<PathBuf>) -> Result<()> {
    let places = match (key_file, whose.given()) {
        (Some(path), owner) => vec![(owner, path)],
        (None, Some(owner)) => vec![(Some(owner), owner.path()?)],
        (None, None) => {
            let mine = secrets::user_key_file().map(|path| (Some(Owner::Admin), path));
            let host = (Some(Owner::Host), Owner::Host.path()?);
            mine.into_iter().chain([host]).collect()
        }
    };
    let mut found = vec![];
    let mut refused = None;
    for (owner, path) in &places {
        match read(path) {
            Ok(keys) => found.extend(keys.into_iter().flatten().map(|k| (*owner, path, k))),
            Err(e) if is(&e, ErrorKind::PermissionDenied) => refused = Some(e),
            Err(e) => return Err(e),
        }
    }
    if found.is_empty() {
        if let Some(e) = refused {
            return Err(e.context("only its owner can read this key, which for a machine is root"));
        }
        let places: Vec<_> = places.iter().map(|p| p.1.display().to_string()).collect();
        bail!(
            "no key in {}; `caravel secrets key create` makes one",
            places.join(" or ")
        );
    }
    if matches!(format, Format::Json) {
        let keys: Vec<_> = found
            .iter()
            .map(|(owner, path, public)| {
                let owner = owner.map(|o| match o {
                    Owner::Admin => "admin",
                    Owner::Host => "host",
                });
                serde_json::json!({ "owner": owner, "file": path, "public_key": public })
            })
            .collect();
        return output::data(format!("{}\n", serde_json::to_string_pretty(&keys)?).as_bytes());
    }
    // In a pipe from another machine, "this machine" would be the wrong one.
    let labels = output::on_terminal() || found.len() > 1;
    for (owner, path, public) in found {
        let what = match owner {
            Some(Owner::Admin) => "your key",
            Some(Owner::Host) => "the key of this machine",
            None => "the key",
        };
        if labels {
            complain!("{what}, in {}:", path.display());
        }
        output::data(format!("{public}\n").as_bytes())?;
    }
    Ok(())
}
