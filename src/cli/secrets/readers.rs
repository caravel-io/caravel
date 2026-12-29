//! `caravel secrets host`, `admin` and `status`: who can read what.
//!
//! Adding or removing someone changes `Caravel.toml` and encrypts the secrets again as one step:
//! everything is worked out before anything is written, and what was written is put back if
//! something fails. The command only ever gives access to the one it was told to add. If more is
//! waiting in `Caravel.toml`, such as a line that came in with a merge, it stops.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read as _;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use serde_json::json;
use toml_edit::{DocumentMut, Item, TableLike};

use super::{Project, agreed, names, printable, show_steps};
use crate::cli::{Format, KeyFile};
use crate::output;
use crate::project::CONFIG_FILE;
use crate::secrets::{
    self, Change, Config, ENCRYPTED_EXTENSION, Keys, Kind, LOCK_FILE, Readers, Step,
};

const HOST_ADD: &str = "Give a host access to its secrets.

  caravel secrets host add web1 age1...
  ssh root@web1 caravel secrets key show --host | caravel secrets host add web1 -

The host can then read data/web1.cvl, everything in data/web1/, and the files that
[secrets.shared] in Caravel.toml gives it. Its name is the short one that `caravel facts
network.hostname` prints on it. `caravel secrets key create --host` makes its key.

It shows which secrets the host will be able to read, and asks. Then it writes the key to
[secrets.hosts] in Caravel.toml and encrypts those secrets again. If anything fails, nothing is
changed. Encrypting them again needs the key of an admin.

A machine that was installed again has a new key. Use --replace for it:

  caravel secrets host add web1 age1... --replace";

const HOST_REMOVE: &str = "Take away a host's access to secrets.

  caravel secrets host remove web1

It takes the host out of [secrets.hosts] in Caravel.toml, and encrypts what the host could read
again without it. That only protects what you encrypt from now on. The host can still open old
versions, such as those in the history of git, so change the passwords themselves. The command
shows which files hold them.

Delete the secret files that belong only to this host first, and its name in [secrets.shared].";

const ADMIN_ADD: &str = "Give a person access to every secret.

  caravel secrets admin add grace age1...

An admin can read every secret of the project, change it, and give access to others. The person
makes the key with `caravel secrets key create --admin`, and sends you the public half that it
prints. Be sure that it came from them.

It asks, writes the key to [secrets.admins] in Caravel.toml, and encrypts every secret again. If
anything fails, nothing is changed. You need the key of an admin yourself, unless nothing is
encrypted yet. Use --replace for somebody who has a new key.";

const ADMIN_REMOVE: &str = "Take away a person's access to the secrets.

  caravel secrets admin remove grace

It takes the person out of [secrets.admins] in Caravel.toml, and encrypts every secret again. That
only protects what you encrypt from now on. The person can still open old versions, such as those
in the history of git, so change the passwords themselves.

The last admin cannot be removed, as nobody could change the secrets afterward.";

pub const STATUS: &str = "Show who can read what, and what is out of date.

  caravel secrets status

It lists every file with secrets, and who can read it according to Caravel.toml. It also says if a
file still has to be encrypted, or was last encrypted for others: `+ web2` means that web2 cannot
read it yet, and `- web2` that web2 still can. It needs no key, and changes nothing.";

#[derive(Subcommand)]
pub enum Hosts {
    /// Give a host access to its secrets, and encrypt them again
    #[command(long_about = HOST_ADD)]
    Add {
        /// The short name of the host
        name: String,
        #[command(flatten)]
        key: NewKey,
    },
    /// Take away a host's access, and encrypt again what it could read
    #[command(long_about = HOST_REMOVE)]
    Remove(Remove),
    /// List the hosts and their public keys
    List(List),
}

#[derive(Subcommand)]
pub enum Admins {
    /// Give a person access to every secret, and encrypt them again
    #[command(long_about = ADMIN_ADD)]
    Add {
        /// A name for the person
        name: String,
        #[command(flatten)]
        key: NewKey,
    },
    /// Take away a person's access, and encrypt every secret again
    #[command(long_about = ADMIN_REMOVE)]
    Remove(Remove),
    /// List the admins and their public keys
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
    /// Give access without asking
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    key: KeyFile,
}

#[derive(Args)]
pub struct Remove {
    /// The name, as `list` shows it
    name: String,
    /// Remove without asking
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    key: KeyFile,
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
        write!(f, "[secrets.{}]", self.key())
    }
}

pub fn hosts(command: Hosts) -> Result<()> {
    match command {
        Hosts::Add { name, key } => add(Group::Hosts, name, key),
        Hosts::Remove(args) => remove(Group::Hosts, args),
        Hosts::List(args) => list(Group::Hosts, args.output),
    }
}

pub fn admins(command: Admins) -> Result<()> {
    match command {
        Admins::Add { name, key } => add(Group::Admins, name, key),
        Admins::Remove(args) => remove(Group::Admins, args),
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
pub fn check_name(group: Group, name: &str) -> Result<()> {
    refuse_private(name)?;
    let fits = !name.is_empty() && name.chars().count() <= 64;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    match group {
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

// --- Caravel.toml --------------------------------------------------------------

/// The table `[secrets.<group>]`, made if it is not there.
fn table(document: &mut DocumentMut, group: Group) -> Result<&mut dyn TableLike> {
    let secrets = document
        .entry("secrets")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
        .context("[secrets] in Caravel.toml is not a table")?;
    let inline = !secrets.iter().any(|(_, item)| item.is_table()) && !secrets.is_empty();
    secrets
        .entry(group.key())
        .or_insert_with(|| match inline {
            // Beside `admins = { ... }`, a header would not be allowed in every place.
            true => toml_edit::value(toml_edit::InlineTable::new()),
            false => toml_edit::table(),
        })
        .as_table_like_mut()
        .with_context(|| format!("{group} in Caravel.toml is not a table"))
}

/// `Caravel.toml` with a key under a name, and everything else as it was.
pub fn with_key(text: &str, group: Group, name: &str, public: &str) -> Result<String> {
    let mut document: DocumentMut = text.parse()?;
    // With nothing but comments in it, they would all end up below the new table.
    let comments = match document.is_empty() {
        true => {
            document.set_trailing("");
            text
        }
        false => "",
    };
    let table = table(&mut document, group)?;
    match table.get_mut(name).and_then(Item::as_value_mut) {
        Some(value) => {
            let around = value.decor().clone();
            *value = public.into();
            *value.decor_mut() = around;
        }
        None => {
            table.insert(name, toml_edit::value(public));
        }
    }
    let mut after = document.to_string();
    if !comments.trim().is_empty() {
        after = format!("{}\n\n{after}", comments.trim_end());
    }
    checked(text, after, group, name, Some(public))
}

/// `Caravel.toml` without a name. Comments stay, also the one above it, as nobody can tell what it
/// is about.
fn without_key(text: &str, group: Group, name: &str) -> Result<String> {
    let document = toml_edit::Document::parse(text)?;
    let line = (document.get("secrets"))
        .and_then(|secrets| secrets.get(group.key()))
        .and_then(Item::as_table)
        .and_then(|table| table.get_key_value(name))
        .and_then(|(key, value)| Some(key.span()?.start..value.span()?.end));
    let after = match line {
        Some(line) => {
            let start = text[..line.start].rfind('\n').map_or(0, |at| at + 1);
            let end = text[line.end..].find('\n');
            let end = end.map_or(text.len(), |at| line.end + at + 1);
            format!("{}{}", &text[..start], &text[end..])
        }
        None => {
            let mut document: DocumentMut = text.parse()?;
            table(&mut document, group)?.remove(name);
            document.to_string()
        }
    };
    checked(text, after, group, name, None)
}

/// The new text, if it says what the old one did apart from this one key. There are many ways to
/// write TOML, and a mistake here could give access to the wrong one.
fn checked(
    before: &str,
    after: String,
    group: Group,
    name: &str,
    public: Option<&str>,
) -> Result<String> {
    let empty = || toml::Value::Table(toml::Table::new());
    let mut wanted: toml::Table = toml::from_str(before)?;
    let keys = (wanted.entry("secrets").or_insert_with(empty))
        .as_table_mut()
        .map(|secrets| secrets.entry(group.key()).or_insert_with(empty))
        .and_then(toml::Value::as_table_mut);
    if let Some(keys) = keys {
        match public {
            Some(public) => keys.insert(name.to_string(), public.into()),
            None => keys.remove(name),
        };
    }
    let is: Option<toml::Table> = toml::from_str(&after).ok();
    if is.as_ref() != Some(&wanted) {
        bail!("cannot change {group} in {CONFIG_FILE} the way it is written; edit it by hand");
    }
    Ok(after)
}

fn config_in(text: &str) -> Result<Config> {
    let mut table: toml::Table = toml::from_str(text)?;
    match table.remove("secrets") {
        Some(secrets) => Ok(secrets.try_into()?),
        None => Ok(Config::default()),
    }
}

// --- adding and removing -------------------------------------------------------

/// A change to who is in `Caravel.toml`, that is not written yet.
struct Edit {
    project: Project,
    /// `Caravel.toml` as it is.
    text: String,
    old: Config,
    group: Group,
    name: String,
    keys: Keys,
    yes: bool,
    /// Standard input held the key, so a question needs the terminal itself.
    piped: bool,
}

impl Edit {
    fn new(group: Group, name: String, key: KeyFile, yes: bool, piped: bool) -> Result<Self> {
        let project = Project::here()?;
        let path = project.base.join(CONFIG_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let old = config_in(&text)?;
        let keys = Keys::new(key.key_file);
        Ok(Self {
            project,
            text,
            old,
            group,
            name,
            keys,
            yes,
            piped,
        })
    }

    /// What has to be encrypted again. Refuses if that would give access to anyone else.
    fn steps(&self, new: &Config) -> Result<Vec<Step>> {
        let base = &self.project.base;
        let steps = secrets::plan_encrypted(base, new).context("nothing was changed")?;
        let lock = secrets::read_lock(base)?;
        for step in steps.iter().filter(|s| !s.gone) {
            let others: Vec<_> = (step.added.keys())
                .filter(|n| **n != self.name)
                .map(|n| printable(n))
                .collect();
            if !others.is_empty() {
                bail!(
                    "Caravel.toml also gives {} access to {}, which nobody has confirmed yet. \
                     Nothing was changed; run `caravel secrets sync` first, which shows it and asks",
                    others.join(", "),
                    printable(&step.file)
                );
            }
            // Its readers are shown from the lock, so that has to be right.
            if let Some(listed) = lock.get(&step.file)
                && secrets::stale(&base.join(&step.file), listed)?
            {
                bail!(
                    "{} is encrypted for others than {LOCK_FILE} says. Nothing was changed; run \
                     `caravel secrets sync` first",
                    printable(&step.file)
                );
            }
        }
        Ok(steps)
    }

    /// Show what happens, ask, and do it.
    fn carry_out(&self, after: String, steps: &[Step], explain: impl FnOnce()) -> Result<()> {
        // Before the question, so that it is not asked for nothing.
        let mut changes = vec![Change {
            path: self.project.base.join(CONFIG_FILE),
            before: Some(self.text.clone().into_bytes()),
            after: after.into_bytes(),
        }];
        if !steps.is_empty() {
            let again = secrets::prepare(&self.project.base, steps, &self.keys).context(
                "nothing was changed, as the secrets have to be encrypted again, which only an \
                 admin can do",
            )?;
            changes.extend(again);
        }
        show_steps(steps);
        explain();
        if !self.yes {
            let question = "Continue? [y/N] ";
            let answer = if self.piped {
                output::ask_on_terminal(question)
            } else if output::can_ask() {
                output::ask(question)
            } else {
                bail!("not changing who can read secrets without confirmation; use --yes");
            };
            agreed(&answer.context("cannot ask for confirmation; use --yes")?)?;
        }
        secrets::commit(&changes)
    }

    /// Say so if whoever runs this is an admin now, and is not one afterward.
    fn warn_of_lockout(&self, new: &Config) {
        let mine = self.keys.public().unwrap_or_default();
        let admin = |config: &Config| config.admins.values().any(|key| mine.contains(key));
        if admin(&self.old) && !admin(new) {
            complain!(
                "{} the key that you use here is no longer that of an admin after this: you cannot \
                 read or change the secrets with it",
                output::warning()
            );
        }
    }

    /// The files that hold secrets which this name can open today.
    fn readable(&self) -> Result<BTreeSet<String>> {
        let base = &self.project.base;
        let lock = secrets::read_lock(base)?;
        let mut files: BTreeSet<String> = (lock.into_iter())
            .filter(|(_, readers)| readers.contains_key(&self.name))
            .map(|(file, _)| file)
            .collect();
        for file in secrets::secret_files(base)? {
            let listed = |r: Readers| r.contains_key(&self.name);
            if self.old.readers(&file).is_ok_and(listed)
                && secrets::holds_secrets(&base.join(&file))?
            {
                files.insert(file);
            }
        }
        Ok(files)
    }
}

/// That ship has sailed: encrypting again does not take back what somebody could read.
fn tell_to_change(name: &str, files: &BTreeSet<String>) {
    if files.is_empty() {
        return;
    }
    complain!(
        "\n{} {name} could read the secrets in these files, and can still open old versions of \
         them, such as those in the history of git. Change the passwords and keys themselves:",
        output::warning()
    );
    for file in files {
        complain!("  {}", printable(file));
    }
}

fn again(steps: &[Step]) -> String {
    match steps.iter().filter(|s| !s.gone).count() {
        0 => String::new(),
        1 => ", and encrypted 1 file again".to_string(),
        n => format!(", and encrypted {n} files again"),
    }
}

fn add(group: Group, name: String, args: NewKey) -> Result<()> {
    check_name(group, &name)?;
    let piped = args.public == "-" && !output::can_ask();
    let public = match args.public.as_str() {
        "-" if piped => {
            let mut given = vec![];
            // Far more than a key, but not endless.
            std::io::stdin().take(1 << 16).read_to_end(&mut given)?;
            public_key(&String::from_utf8_lossy(&given))?
        }
        "-" => public_key(&output::ask("Public key: ")?)?,
        given => public_key(given)?,
    };
    let edit = Edit::new(group, name, args.key, args.yes, piped)?;
    let name = &edit.name;
    let listed = group.of(&edit.old).get(name);
    match (listed, args.replace) {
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
    refuse_shared_key(&edit, &public)?;

    let after = with_key(&edit.text, group, name, &public)?;
    let new = config_in(&after)?;
    let steps = edit.steps(&new)?;
    let old_files = match listed {
        Some(_) => edit.readable()?,
        None => BTreeSet::new(),
    };
    edit.carry_out(after, &steps, || {
        match (group, steps.iter().any(|s| !s.added.is_empty())) {
            (Group::Admins, _) => complain!(
                "\n{name} will be able to read and change every secret of this project, with this \
                 public key:"
            ),
            (Group::Hosts, true) => {
                complain!("\n{name} will be able to read what is marked +, with this public key:");
            }
            (Group::Hosts, false) => complain!(
                "There is no secret for {name} yet. It will be able to read those that you add, \
                 with this public key:"
            ),
        }
        complain!("  {public}");
        if listed.is_some() {
            complain!("The old key is no longer used.");
            tell_to_change("whoever has the old key", &old_files);
        }
        edit.warn_of_lockout(&new);
    })?;
    let what = if listed.is_some() {
        "replaced the key of"
    } else {
        "added"
    };
    let to = if listed.is_some() { "in" } else { "to" };
    say!(
        "{what} {name} {to} {group} in {CONFIG_FILE}{}",
        again(&steps)
    );
    Ok(())
}

/// One key under two names is a mistake with consequences: an admin who gives their own key for
/// that of a host has locked the host out, and a host with the key of an admin can read everything.
fn refuse_shared_key(edit: &Edit, public: &str) -> Result<()> {
    for group in [Group::Admins, Group::Hosts] {
        let mut others = (group.of(&edit.old).iter())
            .filter(|(name, _)| group != edit.group || **name != edit.name);
        if let Some((name, _)) = others.clone().find(|(_, key)| *key == public) {
            bail!(
                "that is the key of {}, in {group}. Each host and each admin needs a key of its \
                 own: `caravel secrets key show` prints the one of the machine that it runs on",
                printable(name)
            );
        }
        if group != edit.group && others.any(|(name, _)| *name == edit.name) {
            bail!("{} is in {group} already; use another name", edit.name);
        }
    }
    Ok(())
}

fn remove(group: Group, args: Remove) -> Result<()> {
    refuse_private(&args.name)?;
    let edit = Edit::new(group, args.name, args.key, args.yes, false)?;
    let name = &edit.name;
    if !group.of(&edit.old).contains_key(name) {
        bail!("{} is not in {group}", output::plain(name, 64));
    }
    if group == Group::Admins && edit.old.admins.len() == 1 {
        bail!(
            "{name} is the only admin, and without one nobody can change the secrets; add another \
             with `caravel secrets admin add` first"
        );
    }
    let after = without_key(&edit.text, group, name)?;
    let new = config_in(&after)?;
    if group == Group::Hosts {
        refuse_leftovers(&edit, &new)?;
    }
    let steps = edit.steps(&new)?;
    let files = edit.readable()?;
    edit.carry_out(after, &steps, || {
        tell_to_change(name, &files);
        edit.warn_of_lockout(&new);
        complain!("\n{name} will be taken out of {group}.");
    })?;
    say!(
        "removed {name} from {group} in {CONFIG_FILE}{}",
        again(&steps)
    );
    Ok(())
}

/// Files that only this host can read, and lists that name it. Caravel does not delete what
/// somebody wrote.
fn refuse_leftovers(edit: &Edit, new: &Config) -> Result<()> {
    let name = &edit.name;
    let lists: Vec<_> = (edit.old.shared.iter())
        .filter(|(_, hosts)| hosts.contains(name))
        .map(|(file, _)| printable(file))
        .collect();
    if !lists.is_empty() {
        bail!(
            "[secrets.shared] in {CONFIG_FILE} names {name}, for {}. Take it out there first",
            lists.join(", ")
        );
    }
    let mut own = vec![];
    for file in secrets::secret_files(&edit.project.base)? {
        if edit.old.readers(&file).is_ok() && new.readers(&file).is_err() {
            own.push(printable(&file));
        }
    }
    if !own.is_empty() {
        bail!(
            "no other host can read {}. Delete what nobody needs any more first, or name \
             another host for it in [secrets.shared]",
            own.join(", ")
        );
    }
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
    gains: Vec<String>,
    loses: Vec<String>,
    error: Option<String>,
}

pub fn status(format: Format) -> Result<()> {
    let Project { base, config } = Project::here()?;
    let lock = secrets::read_lock(&base)?;
    let mut files: BTreeSet<String> = secrets::secret_files(&base)?.into_iter().collect();
    files.extend(lock.keys().cloned());

    let mut rows = BTreeMap::new();
    for file in files {
        let mut row = Row::default();
        let path = base.join(&file);
        if !path.exists() {
            row.out_of_date = true;
            row.notes = vec![format!("deleted, but still in {LOCK_FILE}")];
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
        // One that was never encrypted has nothing that could be out of date.
        let encrypted = lock.contains_key(&file) || secrets::holds_secrets(&path)?;
        match config.readers(&file) {
            Err(e) => {
                row.notes.push(format!("{e:#}"));
                row.error = Some(format!("{e:#}"));
            }
            Ok(readers) => {
                row.readers = readers.into_keys().collect();
                if encrypted && let Some(step) = secrets::step_for(&base, &lock, &config, &file)? {
                    row.out_of_date = true;
                    row.gains = step.added.into_keys().collect();
                    row.loses = step.removed;
                    let gains = row.gains.iter().map(|n| format!(" + {n}"));
                    let loses = row.loses.iter().map(|n| format!(" - {n}"));
                    let changes: String = gains.chain(loses).collect();
                    row.notes.push(match changes.is_empty() {
                        true => "out of date: encrypted for others".to_string(),
                        false => format!("out of date:{changes}"),
                    });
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
