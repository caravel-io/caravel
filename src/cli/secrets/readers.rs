//! `caravel secrets global`, `host`, `share`, `unshare` and `status`: who should be able to read what.
//!
//! All of these only change `Caravel.toml`, and need no key. [`super::rekey`] applies it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use serde_json::json;

use super::{Project, names, printable, settings};
use crate::cli::Format;
use crate::output;
use crate::project::CONFIG_FILE;
use crate::secrets::lock::Plan;
use crate::secrets::{self, COMMON, Config, ENCRYPTED_EXTENSION, Kind, Readers};

/// Said after each change.
const NOT_YET: &str = "Not applied yet: `caravel secrets rekey` does that";

/// The same, and `until` what is still true, unless there is nothing to apply, as for a file that is not there yet.
fn tell_waiting(until: &str) -> Result<()> {
    let project = Project::here()?;
    let plan = Plan::new(&project.base, &project.config, &project.lock, None);
    if !plan.is_ok_and(|plan| plan.is_empty()) {
        complain!("{NOT_YET}{until}");
    }
    Ok(())
}

const HOST_ADD: &str = "Add a host with its public key.

  caravel secrets host add web1 age1...
  ssh root@web1 caravel secrets key show --host | caravel secrets host add web1 -

The name is the short one that `caravel facts network.hostname` prints on the host, and
`caravel secrets key create --host` makes its key there. The host can then read data/web1.cvl,
everything in data/web1/, data/common.cvl and data/common/, and the files that `caravel secrets share`
gives it.

This only changes [secrets.hosts] in Caravel.toml. `caravel secrets rekey` applies it.

A machine that was installed again has a new key. Use --replace for it:

  caravel secrets host add web1 age1... --replace";

const HOST_REMOVE: &str = "Take out a host.

  caravel secrets host remove web1

This only changes [secrets.hosts] in Caravel.toml. The host can read its secrets until
`caravel secrets rekey` has applied it, which also shows which passwords to change.";

const GLOBAL_ADD: &str = "Add a key that can read every secret.

  caravel secrets key create
  caravel secrets global add anne age1...
  caravel secrets rekey

Whoever has the key can read and change every secret of the project, and give access to others. The
steps are the same for the first key and for all that follow. `key create` runs on the computer of the
person, and prints the public key. If somebody sent it to you, be sure that it came from them.

This only changes [secrets.global] in Caravel.toml. `rekey` applies it, and takes somebody who has a
global key already. In a new project, that is whoever added the first one.

Use --replace for somebody who has a new key.";

const GLOBAL_REMOVE: &str = "Take out a key that can read every secret.

  caravel secrets global remove grace

This only changes [secrets.global] in Caravel.toml. Whoever has the key can read all secrets until
`caravel secrets rekey` has applied it, which also shows which passwords to change.

The last one cannot be removed, as nobody could change the secrets afterward.";

pub const SHARE: &str = "Let hosts read a file.

  caravel secrets share data/smtp.cvl mail1 @db

A name is a host, `web*` is every host whose name begins with web, and `@db` is a tag from [tags] in
Caravel.toml. A file such as data/web1.cvl does not need this for web1, nor does data/common.cvl,
which all hosts can read.

This only changes [secrets.files] in Caravel.toml. `caravel secrets rekey` applies it.";

pub const UNSHARE: &str = "Take back what `share` gave.

  caravel secrets unshare data/smtp.cvl mail1

This only changes [secrets.files] in Caravel.toml. The hosts can read the file until
`caravel secrets rekey` has applied it, which also shows which passwords to change.";

pub const STATUS: &str = "Show who can read what, and what is not applied yet.

  caravel secrets status

It lists every file with secrets, and who can read it according to Caravel.toml. It also says if a
file still has to be encrypted, or if `caravel secrets rekey` has not run yet: `+ web2` means that web2
cannot read it yet, and `- web2` that web2 still can. It needs no key, and changes nothing.";

#[derive(Subcommand)]
pub enum Hosts {
    /// Add a host with its public key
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
pub enum Globals {
    /// Add a key that can read every secret
    #[command(long_about = GLOBAL_ADD)]
    Add {
        /// A name for whoever has the key
        name: String,
        #[command(flatten)]
        key: NewKey,
    },
    /// Take out a key that can read every secret
    #[command(long_about = GLOBAL_REMOVE)]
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
}

#[derive(Args)]
pub struct Remove {
    /// The name, as `list` shows it
    name: String,
}

#[derive(Args)]
pub struct List {
    /// How to print
    #[arg(long, value_enum, default_value = "text")]
    output: Format,
}

/// One of the two lists of keys in `Caravel.toml`.
#[derive(Clone, Copy, PartialEq)]
pub enum Group {
    Global,
    Hosts,
}

impl Group {
    fn key(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Hosts => "hosts",
        }
    }

    fn of(self, config: &Config) -> &Readers {
        match self {
            Self::Global => &config.global,
            Self::Hosts => &config.hosts,
        }
    }
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "[secrets.{}]", self.key())
    }
}

pub fn hosts(command: Hosts) -> Result<()> {
    match command {
        Hosts::Add { name, key } => add(Group::Hosts, &name, &key),
        Hosts::Remove(args) => remove(Group::Hosts, &args.name),
        Hosts::List(args) => list(Group::Hosts, args.output),
    }
}

pub fn globals(command: Globals) -> Result<()> {
    match command {
        Globals::Add { name, key } => add(Group::Global, &name, &key),
        Globals::Remove(args) => remove(Group::Global, &args.name),
        Globals::List(args) => list(Group::Global, args.output),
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
        Group::Global
            if fits
                && name.trim() == name
                && (name.chars()).all(|c| {
                    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '@' | '+' | '\\' | ' ')
                }) =>
        {
            Ok(())
        }
        Group::Global => bail!(
            "the name for a global key has only letters, digits, spaces and `-_.@+\\`, and at most 64 of them"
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

fn add(group: Group, name: &str, given: &NewKey) -> Result<()> {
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
    project.write(&settings::with(
        &project.text,
        group.key(),
        name,
        &public.into(),
    )?)?;
    match listed {
        Some(_) => say!("replaced the key of {name} in {group} in {CONFIG_FILE}"),
        None => say!("added {name} to {group} in {CONFIG_FILE}"),
    }
    complain!("{NOT_YET}");
    Ok(())
}

/// One key under two names is a mistake with consequences: whoever gives their own key for
/// that of a host has locked the host out, and a host with a global key can read everything.
fn refuse_shared_key(config: &Config, group: Group, name: &str, public: &str) -> Result<()> {
    for other in [Group::Global, Group::Hosts] {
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

fn remove(group: Group, name: &str) -> Result<()> {
    refuse_private(name)?;
    let project = Project::here()?;
    let config = &project.config;
    if !group.of(config).contains_key(name) {
        bail!("{} is not in {group}", output::plain(name, 64));
    }
    if group == Group::Global && config.global.len() == 1 {
        bail!(
            "{name} is the only one, and without a global key nobody can change the secrets; add another \
             with `caravel secrets global add` first"
        );
    }
    if group == Group::Hosts {
        // It would be an error afterward, as a name or a pattern for nobody is mostly a mistake.
        let mut without = Config::default();
        without.hosts.clone_from(&config.hosts);
        without.hosts.remove(name);
        without.tags.clone_from(&config.tags);
        for (file, readers) in &config.files {
            if let Some(reader) = readers.iter().find(|reader| without.meant(reader).is_err()) {
                let (file, reader) = (printable(file), printable(reader));
                bail!(
                    "[secrets.files] in {CONFIG_FILE} names {reader}, for {file}, and that would be nobody \
                     without {name}. Take it out there first, with `caravel secrets unshare {file} '{reader}'`"
                );
            }
        }
    }
    project.write(&settings::without(&project.text, group.key(), name)?)?;
    say!("removed {name} from {group} in {CONFIG_FILE}");
    complain!("{NOT_YET}. Until then, {name} can read what it could before");
    Ok(())
}

pub fn share(file: &Path, readers: &[String]) -> Result<()> {
    let (project, file) = Project::of(file)?;
    let mut list = project.config.files.get(&file).cloned().unwrap_or_default();
    let mut added = vec![];
    for reader in readers {
        refuse_private(reader)?;
        // A mistake would be there in each command that follows.
        project.config.meant(reader)?;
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
    let list = toml::Value::from(list);
    project.write(&settings::with(&project.text, "files", &file, &list)?)?;
    say!(
        "shared {} with {} in {CONFIG_FILE}",
        printable(&file),
        added.join(", ")
    );
    tell_waiting("")
}

pub fn unshare(file: &Path, readers: &[String]) -> Result<()> {
    let (project, file) = Project::of(file)?;
    let mut list = project.config.files.get(&file).cloned().unwrap_or_default();
    for reader in readers {
        if !list.contains(reader) {
            bail!(
                "{} is not shared with {:?}; [secrets.files] in {CONFIG_FILE} has: {}",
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
    let after = match list.is_empty() {
        true => settings::without(&project.text, "files", &file)?,
        false => settings::with(&project.text, "files", &file, &toml::Value::from(list))?,
    };
    project.write(&after)?;
    let readers: Vec<_> = readers.iter().map(|r| printable(r)).collect();
    say!(
        "{} is not shared with {} any more in {CONFIG_FILE}",
        printable(&file),
        readers.join(", ")
    );
    tell_waiting(". Until then, they can read the file")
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
    gains: Vec<String>,
    loses: Vec<String>,
    error: Option<String>,
}

pub fn status(format: Format) -> Result<()> {
    let project = Project::here()?;
    let (base, config, lock) = (&project.base, &project.config, &project.lock);
    let mut files: BTreeSet<String> = secrets::secret_files(base)?.into_iter().collect();
    files.extend(config.keys.keys().cloned());
    files.extend(lock.files.keys().cloned());

    // A mistake about one file is shown there.
    let plan = Plan::new(base, config, lock, None).unwrap_or_default();
    let mut rows = BTreeMap::new();
    for file in files {
        let mut row = Row::default();
        let path = base.join(&file);
        if !path.exists() {
            row.out_of_date = true;
            row.notes = vec!["deleted, but still has a key".to_string()];
            rows.insert(file, row);
            continue;
        }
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
                if let Some(step) = plan.steps.iter().find(|step| step.file == file) {
                    row.out_of_date = true;
                    row.gains = step.added.keys().cloned().collect();
                    row.loses.clone_from(&step.removed);
                    let gains = row.gains.iter().map(|n| format!(" + {n}"));
                    let loses = row.loses.iter().map(|n| format!(" - {n}"));
                    let changes: String = gains.chain(loses).collect();
                    row.notes.push(format!("not applied yet:{changes}"));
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
                    "gains": row.gains,
                    "loses": row.loses,
                    "error": row.error,
                })
            })
            .collect();
        return print_json(&json!({
            "global": config.global,
            "hosts": config.hosts,
            "files": files,
        }));
    }

    let or_none = |readers: &Readers| match readers.is_empty() {
        true => "(none)".to_string(),
        false => names(readers),
    };
    say!("global: {}", or_none(&config.global));
    say!("hosts:  {}", or_none(&config.hosts));
    say!("");
    if rows.is_empty() {
        say!("no file holds a secret yet");
        return Ok(());
    }
    if !plan.is_empty() {
        say!("Caravel.toml has changes that are not applied: run `caravel secrets rekey`\n");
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
