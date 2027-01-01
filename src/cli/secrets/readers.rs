//! `caravel secrets admin`, `host`, `share`, `unshare` and `status`: who can read what.
//!
//! All but the last change `secrets.toml` and the secrets in one step.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use serde_json::json;

use super::{Apply, Project, names, printable, settings};
use crate::cli::Format;
use crate::output;
use crate::secrets::{
    self, COMMON, Config, ENCRYPTED_EXTENSION, FIRST_KEY, Kind, Readers, SECRETS_FILE, access,
};

const HOST_ADD: &str = "Let a host read its secrets.

  caravel secrets host add web1 age1...
  ssh root@web1 caravel secrets key show --host | caravel secrets host add web1 - --yes

The name is the short one that `caravel facts network.hostname` prints on the host, and
`caravel secrets key create --host` makes its key there. The host can then read data/web1.cvl,
everything in data/web1/, data/common.cvl and data/common/, and the files that `caravel secrets share`
gives it, also by a tag or a pattern that fits its name.

This adds it to [hosts] in secrets.toml, and encrypts these files for it. It shows which ones, and
asks first. It takes the key of somebody who can read them.

A machine that was installed again has a new key. Use --replace for it:

  caravel secrets host add web1 age1... --replace";

const HOST_REMOVE: &str = "Take out a host.

  caravel secrets host remove web1

This takes it out of secrets.toml, and gives the files that it could read a new key. It also shows
which passwords to change, as the host can still open old versions of these files.";

const ADMIN_ADD: &str = "Let somebody read every secret.

  caravel secrets key create
  caravel secrets admin add anne age1...

`key create` runs on the computer of the person, and prints the public key. An admin can read and
change every secret of the project, and give access to others.

The first admin adds themself. After that, it takes somebody who can read the secrets already, as
this encrypts all of them for the new admin too. It shows that, and asks first.

Use --replace for somebody who has a new key.";

const ADMIN_REMOVE: &str = "Take out somebody who can read every secret.

  caravel secrets admin remove grace

This takes them out of secrets.toml, and gives every file with secrets a new key. It also shows which
passwords to change, as they can still open old versions of these files. Whoever can change the
repository can add themself again, so take that away too.

The last one cannot be removed, as nobody could change the secrets afterward.";

pub const SHARE: &str = "Let hosts read a file.

  caravel secrets share data/smtp.cvl mail1 @db

A name is a host, `web*` is every host whose name begins with web, and `@db` is a tag from [tags] in
Caravel.toml. A file such as data/web1.cvl does not need this for web1, nor does data/common.cvl,
which all hosts can read.

This changes [files] in secrets.toml. If the file is there already, it is also encrypted for these
hosts, which takes the key of somebody who can read it.";

pub const UNSHARE: &str = "Take back what `share` gave.

  caravel secrets unshare data/smtp.cvl mail1

This changes [files] in secrets.toml, and gives the file a new key. It also shows which passwords to
change, as the hosts can still open old versions of the file.";

pub const STATUS: &str = "Show who can read what.

  caravel secrets status

It lists every file with secrets, and who can read it according to secrets.toml. It also says if a
file still has to be encrypted, or if it is for others than secrets.toml says, which
`caravel secrets rekey` puts right. It needs no key, and changes nothing.";

#[derive(Subcommand)]
pub enum Hosts {
    /// Let a host read its secrets
    #[command(long_about = HOST_ADD)]
    Add {
        /// The short name of the host
        name: String,
        #[command(flatten)]
        key: NewKey,
    },
    /// Take out a host
    #[command(long_about = HOST_REMOVE)]
    Remove(Remove),
    /// List the hosts and their public keys
    List(List),
}

#[derive(Subcommand)]
pub enum Admins {
    /// Let somebody read every secret
    #[command(long_about = ADMIN_ADD)]
    Add {
        /// The name of the person
        name: String,
        #[command(flatten)]
        key: NewKey,
    },
    /// Take out somebody who can read every secret
    #[command(long_about = ADMIN_REMOVE)]
    Remove(Remove),
    /// List the names and their public keys
    List(List),
}

#[derive(Args)]
pub struct NewKey {
    /// The public key, which begins with `age1`; `-` reads it from standard input
    #[arg(value_name = "PUBLIC_KEY")]
    public: String,
    /// Replace the key that is listed under this name
    #[arg(long)]
    replace: bool,
    #[command(flatten)]
    apply: Apply,
}

#[derive(Args)]
pub struct Remove {
    /// The name, as `list` shows it
    name: String,
    #[command(flatten)]
    apply: Apply,
}

#[derive(Args)]
pub struct List {
    /// How to print
    #[arg(long, value_enum, default_value = "text")]
    output: Format,
}

/// One of the two lists of keys in `secrets.toml`.
#[derive(Clone, Copy, PartialEq)]
pub enum Group {
    Admins,
    Hosts,
}

impl Group {
    fn key(self) -> &'static str {
        match self {
            Self::Admins => "admins",
            Self::Hosts => "hosts",
        }
    }

    fn of(self, config: &Config) -> &Readers {
        match self {
            Self::Admins => &config.admins,
            Self::Hosts => &config.hosts,
        }
    }
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "[{}] in {SECRETS_FILE}", self.key())
    }
}

pub fn hosts(command: Hosts) -> Result<()> {
    match command {
        Hosts::Add { name, key } => add(Group::Hosts, &name, key),
        Hosts::Remove(args) => remove(Group::Hosts, &args.name, args.apply),
        Hosts::List(args) => list(Group::Hosts, args.output),
    }
}

pub fn admins(command: Admins) -> Result<()> {
    match command {
        Admins::Add { name, key } => add(Group::Admins, &name, key),
        Admins::Remove(args) => remove(Group::Admins, &args.name, args.apply),
        Admins::List(args) => list(Group::Admins, args.output),
    }
}

// --- what is given -------------------------------------------------------------

/// Refuse a private key without repeating any of it.
fn refuse_private(text: &str) -> Result<()> {
    let upper = text.to_uppercase();
    if upper.contains("AGE-SECRET-KEY-") || upper.contains("PRIVATE KEY") {
        bail!(
            "that is a private key, which must never leave its machine. Anyone who saw it can read \
             the same secrets, and it may be in the history of your shell: make a new key, and \
             give the public one, which begins with `age1`"
        );
    }
    Ok(())
}

/// A host's name becomes the name of its files, and all of them are shown to people who decide by
/// them. The name is not repeated, as it may be anything that was pasted in the wrong place.
fn check_name(group: Group, name: &str) -> Result<()> {
    refuse_private(name)?;
    let fits = !name.is_empty() && name.chars().count() <= 64;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    match group {
        Group::Hosts if name == COMMON => {
            bail!("no host can be called {COMMON}, as all hosts can read data/{COMMON}.cvl")
        }
        Group::Hosts if fits && name.chars().all(plain) => Ok(()),
        Group::Hosts if fits && name.chars().all(|c| plain(c) || c == '.') => bail!(
            "a host goes by its short name, without the domain, as `caravel facts \
             network.hostname` prints on it"
        ),
        Group::Hosts => bail!("the name of a host has only letters, digits, `-` and `_`"),
        Group::Admins
            if fits
                && name.trim() == name
                && (name.chars()).all(|c| {
                    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | '+' | '\\' | ' ')
                }) =>
        {
            Ok(())
        }
        Group::Admins => bail!(
            "the name of an admin has only letters, digits, spaces and `-_.@+\\`, and at most 64 of them"
        ),
    }
}

/// The one public key in some text, which may have other words around it, such as a greeting that
/// a server prints when somebody logs in.
fn public_key(text: &str) -> Result<String> {
    refuse_private(text)?;
    let words = text.split_whitespace().map(|w| w.trim_matches(['"', '\'']));
    let found: BTreeSet<&str> = words.filter(|w| w.starts_with("age1")).collect();
    let mut found = found.into_iter();
    match (found.next(), found.next()) {
        (Some(key), None) => {
            let key = secrets::parse_recipient("", key);
            // The reason is not shown, as it would not help, and could repeat what was given.
            let key = key.ok().context(
                "that public key is not complete, or of a kind that Caravel does not use; copy all \
                 of what `caravel secrets key show` prints",
            )?;
            Ok(key.to_string())
        }
        (Some(_), Some(_)) => bail!("more than one public key was given"),
        (None, _) if text.trim().is_empty() => bail!("no public key was given"),
        (None, _) if text.contains("ssh-") => bail!(
            "that is a key for SSH; the one for secrets begins with `age1`, and `caravel secrets \
             key show` prints it"
        ),
        (None, _) => bail!(
            "that is not a public key, which begins with `age1`; `caravel secrets key show` prints it"
        ),
    }
}

// --- adding and removing -------------------------------------------------------

fn add(group: Group, name: &str, given: NewKey) -> Result<()> {
    check_name(group, name)?;
    let public = match given.public.as_str() {
        "-" if output::can_ask() => public_key(&output::ask("Public key: ")?)?,
        "-" => {
            let mut text = vec![];
            // Far more than a key, but not endless.
            std::io::stdin().take(1 << 16).read_to_end(&mut text)?;
            public_key(&String::from_utf8_lossy(&text))?
        }
        given => public_key(given)?,
    };
    let project = Project::here()?;
    if group == Group::Hosts {
        needs_admin(&project.config)?;
    }
    let listed = group.of(&project.config).get(name);
    match (listed, given.replace) {
        (Some(key), _) if *key == public => {
            say!("{name} is in {group} with this key already");
            return Ok(());
        }
        (Some(_), false) => bail!(
            "{name} is in {group} with another key. If it has a new one, as after installing a \
             machine again, use --replace"
        ),
        (None, true) => bail!("{name} is not in {group}, so there is no key to replace"),
        _ => {}
    }
    refuse_shared_key(&project.config, group, name, &public)?;
    let replaced = listed.is_some();
    let after = settings::with(project.text()?, group.key(), name, &public.into())?;
    let apply = Apply {
        piped: given.public == "-",
        ..given.apply
    };
    project.change(&after, apply)?;
    match replaced {
        true => say!("replaced the key of {name} in {group}"),
        false => say!("added {name} to {group}"),
    }
    Ok(())
}

/// Nobody could add a host to the secrets otherwise, as nobody could open them.
fn needs_admin(config: &Config) -> Result<()> {
    if config.admins.is_empty() {
        bail!("no admin in {SECRETS_FILE} yet, who has to come first. {FIRST_KEY}");
    }
    Ok(())
}

/// One key under two names is a mistake with consequences: whoever gives their own key for
/// that of a host has locked the host out, and a host with the key of an admin can read everything.
fn refuse_shared_key(config: &Config, group: Group, name: &str, public: &str) -> Result<()> {
    for other in [Group::Admins, Group::Hosts] {
        let mut others =
            (other.of(config).iter()).filter(|(listed, _)| other != group || *listed != name);
        if let Some((name, _)) = others.clone().find(|(_, key)| *key == public) {
            bail!(
                "that is the key of {}, in {other}. Each name needs a key of its own: `caravel secrets key show` \
                 prints yours, and with --host that of the machine that it runs on",
                printable(name)
            );
        }
        if other != group && others.any(|(listed, _)| listed == name) {
            bail!("{name} is in {other} already; use another name");
        }
    }
    Ok(())
}

fn remove(group: Group, name: &str, apply: Apply) -> Result<()> {
    refuse_private(name)?;
    let project = Project::here()?;
    let config = &project.config;
    if !group.of(config).contains_key(name) {
        bail!("{} is not in {group}", output::plain(name, 64));
    }
    if group == Group::Admins && config.admins.len() == 1 {
        bail!(
            "{name} is the only one, and without an admin nobody can change the secrets; add another \
             with `caravel secrets admin add` first"
        );
    }
    let mut after = settings::without(project.text()?, group.key(), name)?;
    let mut shared = vec![];
    if group == Group::Hosts {
        // Another machine with this name should not get them by itself.
        for (file, readers) in config
            .files
            .iter()
            .filter(|(_, r)| r.iter().any(|r| r == name))
        {
            let others: Vec<_> = readers.iter().filter(|r| *r != name).cloned().collect();
            after = with_list(&after, file, others)?;
            shared.push(printable(file));
        }
    }
    project.change(&after, apply)?;
    say!("removed {name} from {group}");
    if !shared.is_empty() {
        say!("took {name} out of the lists of: {}", shared.join(", "));
    }
    Ok(())
}

/// `secrets.toml` with this list for a file, or without the file if it is empty.
fn with_list(text: &str, file: &str, list: Vec<String>) -> Result<String> {
    match list.is_empty() {
        true => settings::without(text, "files", file),
        false => settings::with(text, "files", file, &toml::Value::from(list)),
    }
}

pub fn share(file: &Path, readers: &[String], apply: Apply) -> Result<()> {
    let (project, file) = Project::of(file)?;
    needs_admin(&project.config)?;
    let mut list = project.config.files.get(&file).cloned().unwrap_or_default();
    let mut added = vec![];
    for reader in readers {
        refuse_private(reader)?;
        // A mistake would be there in each command that follows.
        if project.config.meant(reader)?.is_empty() {
            if project.config.tags.contains_key(reader) {
                bail!("no host is called {reader}, but a tag is: write '@{reader}'");
            }
            complain!(
                "{} no host has a key for {:?} yet",
                output::warning(),
                output::plain(reader, 64)
            );
        }
        if !list.contains(reader) {
            list.push(reader.clone());
            added.push(printable(reader));
        }
    }
    if added.is_empty() {
        say!(
            "{} is shared with {} already",
            printable(&file),
            readers.join(", ")
        );
        return Ok(());
    }
    project.change(&with_list(project.text()?, &file, list)?, apply)?;
    say!("shared {} with {}", printable(&file), added.join(", "));
    Ok(())
}

pub fn unshare(file: &Path, readers: &[String], apply: Apply) -> Result<()> {
    let (project, file) = Project::of(file)?;
    let mut list = project.config.files.get(&file).cloned().unwrap_or_default();
    for reader in readers {
        if !list.contains(reader) {
            bail!(
                "{} is not shared with {:?}; [files] in {SECRETS_FILE} has: {}",
                printable(&file),
                output::plain(reader, 64),
                match list.is_empty() {
                    true => "nothing for it".to_string(),
                    false => printable(&list.join(", ")),
                }
            );
        }
        list.retain(|listed| listed != reader);
    }
    project.change(&with_list(project.text()?, &file, list)?, apply)?;
    let readers: Vec<_> = readers.iter().map(|r| printable(r)).collect();
    say!(
        "{} is not shared with {} any more",
        printable(&file),
        readers.join(", ")
    );
    Ok(())
}

// --- showing -------------------------------------------------------------------

fn print_json(value: &serde_json::Value) -> Result<()> {
    output::data(format!("{}\n", serde_json::to_string_pretty(value)?).as_bytes())
}

fn list(group: Group, format: Format) -> Result<()> {
    let project = Project::here()?;
    let keys = group.of(&project.config);
    if matches!(format, Format::Json) {
        let keys = keys.iter();
        let keys: Vec<_> = keys
            .map(|(name, key)| json!({ "name": name, "public_key": key }))
            .collect();
        return print_json(&json!(keys));
    }
    if keys.is_empty() {
        say!("nobody is in {group}");
    }
    let width = keys.keys().map(|n| n.chars().count()).max().unwrap_or(0);
    for (name, key) in keys {
        say!("{:<width$}  {}", printable(name), printable(key));
    }
    Ok(())
}

/// One file with secrets.
#[derive(Default)]
struct Row {
    readers: Vec<String>,
    notes: Vec<String>,
    /// For the report in JSON.
    waiting: bool,
    out_of_date: bool,
    error: Option<String>,
}

pub fn status(format: Format) -> Result<()> {
    let project = Project::here()?;
    let (base, config) = (&project.base, &project.config);
    // A mistake about one file is shown there.
    let steps = access::steps(base, config, config).unwrap_or_default();
    let mut rows = BTreeMap::new();
    for file in secrets::secret_files(base)? {
        let mut row = Row::default();
        let path = base.join(&file);
        let encrypted_file = file.ends_with(&format!(".{ENCRYPTED_EXTENSION}"));
        row.waiting = !encrypted_file
            && secrets::file_markers(&path)?
                .iter()
                .any(|m| m.kind == Kind::Encrypt);
        if row.waiting {
            row.notes.push("not encrypted yet".to_string());
        }
        match config.readers(&file) {
            Err(e) => {
                row.notes.push(format!("{e:#}"));
                row.error = Some(format!("{e:#}"));
            }
            Ok(readers) => {
                row.readers = readers.into_keys().collect();
                if steps.iter().any(|step| step.file == file) {
                    row.out_of_date = true;
                    row.notes
                        .push("encrypted for others: run `caravel secrets rekey`".to_string());
                }
            }
        }
        rows.insert(file, row);
    }

    if matches!(format, Format::Json) {
        let files: Vec<_> = rows
            .iter()
            .map(|(file, row)| {
                json!({
                    "file": file,
                    "readers": row.readers,
                    "out_of_date": row.out_of_date,
                    "waiting": row.waiting,
                    "error": row.error,
                })
            })
            .collect();
        return print_json(&json!({
            "admins": config.admins,
            "hosts": config.hosts,
            "files": files,
        }));
    }

    let or_none = |readers: &Readers| match readers.is_empty() {
        true => "(none)".to_string(),
        false => names(readers),
    };
    say!("admins: {}", or_none(&config.admins));
    say!("hosts:  {}", or_none(&config.hosts));
    say!("");
    if rows.is_empty() {
        say!("no file holds a secret yet");
        return Ok(());
    }
    let width = rows.keys().map(|f| f.chars().count()).max().unwrap_or(0);
    for (file, row) in &rows {
        let readers = row.readers.join(", ");
        let notes = match row.notes.is_empty() {
            true => String::new(),
            false => format!("  ({})", row.notes.join("; ")),
        };
        say!(
            "{:<width$}  {}",
            printable(file),
            printable(format!("{readers}{notes}").trim_start())
        );
    }
    Ok(())
}
