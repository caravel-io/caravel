//! `caravel secrets`: keys, encrypted values and files, and who can read them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

mod keys;
mod readers;
mod settings;

use super::scratch::Scratch;
use super::{Format, KeyFile};
use crate::output;
use crate::project::{CONFIG_FILE, find_base, secrets_config};
use crate::secrets::lock::{FileKey, Lock, Me, Plan, open_all};
use crate::secrets::{
    self, Change, Config, ENCRYPTED_EXTENSION, FIRST_KEY, Keys, Kind, LOCK_FILE, Readers, Session,
};

const REKEY: &str = "Apply every change of who can read what.

  caravel secrets rekey

Caravel.toml says who should be able to read the secrets, and this makes it so: it encrypts them for
exactly the people and hosts listed there. Until then, a new key opens nothing, and a removed one
still works. Run it after `global`, `host`, `share` and `unshare`, after changing [tags] or
[secrets.files] by hand, and after a merge.

It shows who gains and who loses access, and asks before it does anything. It takes somebody who has a
global key already, so that nobody new can let themselves in. In a new project, that is whoever added
the first one.

Whoever could read a secret can still open old versions, such as those in the history of git. So it
also shows which passwords to change after somebody was removed.";

#[derive(Subcommand)]
pub enum Command {
    /// The key of this machine, or your own
    #[command(subcommand)]
    Key(keys::Command),
    /// The hosts that have a key, and so can read their secrets
    #[command(subcommand)]
    Host(readers::Hosts),
    /// The keys that can read and change every secret
    #[command(subcommand)]
    Global(readers::Globals),
    /// Let hosts or tags read a file
    #[command(long_about = readers::SHARE)]
    Share {
        /// The file, such as data/smtp.cvl. It need not exist yet
        file: PathBuf,
        /// Hosts such as web1, patterns such as 'web*', and tags such as @db
        #[arg(required = true, value_name = "HOST|@TAG")]
        readers: Vec<String>,
    },
    /// Take back what `share` gave
    #[command(long_about = readers::UNSHARE)]
    Unshare {
        /// The file, as in `share`
        file: PathBuf,
        /// What to take out of its list
        #[arg(required = true, value_name = "HOST|@TAG")]
        readers: Vec<String>,
    },
    /// Apply every change of who can read what
    #[command(long_about = REKEY)]
    Rekey {
        /// Do it without asking
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        key: KeyFile,
    },
    /// Show who can read what, and what is not applied yet
    #[command(long_about = readers::STATUS)]
    Status {
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Edit a data file with its values decrypted
    Edit {
        /// The data file, such as data/web1.cvl
        file: PathBuf,
        #[command(flatten)]
        key: KeyFile,
    },
    /// Encrypt every `caravel.encrypt("...")` waiting in the project, or one string or file
    Encrypt {
        /// Only encrypt what is waiting in these .cvl files
        #[arg(value_name = "FILE", conflicts_with = "destination")]
        waiting: Vec<PathBuf>,
        /// Encrypt one string to paste into this .cvl file, or `--file` into this .age file.
        /// The value will only open there
        #[arg(long = "to", value_name = "FILE")]
        destination: Option<PathBuf>,
        /// The text to encrypt; asked for if omitted. It may stay in your shell history
        #[arg(long, conflicts_with = "file", requires = "destination")]
        string: Option<String>,
        /// A file to encrypt into the destination, which must end in .age
        #[arg(long, requires = "destination")]
        file: Option<PathBuf>,
        #[command(flatten)]
        key: KeyFile,
    },
    /// Print a data file or an encrypted file with its secrets decrypted
    Decrypt {
        /// A .cvl data file or a .age file
        file: PathBuf,
        /// Decrypt only this value, as copied from `caravel.secret("...")` in the file
        #[arg(long)]
        string: Option<String>,
        /// Write to this file, readable only by you, instead of the screen
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        #[command(flatten)]
        key: KeyFile,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::Key(command) => keys::run(command)?,
        Command::Host(command) => readers::hosts(command)?,
        Command::Global(command) => readers::globals(command)?,
        Command::Share { file, readers } => readers::share(&file, &readers)?,
        Command::Unshare { file, readers } => readers::unshare(&file, &readers)?,
        Command::Rekey { yes, key } => rekey(yes, key.key_file)?,
        Command::Status { output } => readers::status(output)?,
        Command::Edit { file, key } => edit(&file, key.key_file)?,
        Command::Encrypt {
            waiting,
            destination,
            string,
            file,
            key,
        } => match (destination, Keys::new(key.key_file)) {
            (Some(destination), keys) => encrypt(&destination, string, file, &keys)?,
            (None, keys) => encrypt_waiting(&waiting, &keys)?,
        },
        Command::Decrypt {
            file,
            string,
            out,
            key,
        } => decrypt(&file, string, out, key.key_file)?,
    }
    Ok(true)
}

/// The project that a command works in.
struct Project {
    base: PathBuf,
    config: Config,
    lock: Lock,
    /// The lock as it is.
    old: Lock,
    /// `Caravel.toml` as it is.
    text: String,
    /// `secrets.lock` as it is, if there is one.
    lock_before: Option<Vec<u8>>,
}

impl Project {
    /// The nearest directory at or above `start` with a `Caravel.toml`.
    fn containing(start: &Path) -> Result<Self> {
        let start = absolute(start)?;
        let base = find_base(&start)?.with_context(|| {
            format!(
                "no {CONFIG_FILE} at or above {}; start a project with `caravel init`",
                start.display()
            )
        })?;
        let path = base.join(CONFIG_FILE);
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let lock = Lock::read(&base)?;
        Ok(Self {
            config: secrets_config(&base)?,
            lock_before: secrets::read_if_there(&base.join(LOCK_FILE))?,
            old: lock.clone(),
            lock,
            base,
            text,
        })
    }

    fn here() -> Result<Self> {
        Self::containing(&std::env::current_dir()?)
    }

    /// The project holding `file`, and the file's name in it. It need not exist yet.
    fn of(file: &Path) -> Result<(Self, String)> {
        let file = absolute(file)?;
        let project = Self::containing(file.parent().unwrap_or(Path::new("/")))?;
        let name = secrets::name_of(&project.base, &file)?;
        Ok((project, name))
    }

    fn session(&self, key_file: Option<PathBuf>) -> Rc<Session> {
        Session::new(&self.base, key_file)
    }

    /// Replace `Caravel.toml`.
    fn write(&self, text: &str) -> Result<()> {
        secrets::commit(&[self.settings(text.to_string())])
    }

    fn settings(&self, after: String) -> Change {
        Change {
            path: self.base.join(CONFIG_FILE),
            before: Some(self.text.clone().into_bytes()),
            after: after.into_bytes(),
        }
    }

    /// Whoever runs this, with a global key that is applied.
    fn me(&self, keys: &Keys) -> Result<Me> {
        if self.lock.global.is_empty() && !self.config.keys.is_empty() {
            bail!(
                "{LOCK_FILE} is empty or gone, and with it the keys of the files with secrets; get it back from git"
            );
        }
        if self.lock.global.is_empty() {
            bail!("no global key is applied yet: run `caravel secrets rekey` first");
        }
        Me::find(&self.lock.global, keys)?.with_context(|| {
            format!(
                "this takes a global key that is applied already: {}",
                names(&self.lock.global)
            )
        })
    }

    /// The public key that `file` is encrypted for. **It never gives anyone access**: a new file is only for whoever runs this, whose key comes from
    /// their own computer, and the key of one that is there has to be one that they made or confirmed.
    fn key_for(&mut self, file: &str, keys: &Keys) -> Result<String> {
        self.config.readers(file)?;
        let me = self.me(keys)?;
        if self.config.keys.contains_key(file) {
            // What is encrypted for a key that nobody has is lost.
            if self.lock.readers(file).is_empty() {
                bail!(
                    "nobody could open what is encrypted for {file}, as its key is not in {LOCK_FILE}. If that was deleted \
                     or damaged, get it back from git"
                );
            }
            let key = FileKey::open(&self.config, &self.lock, file, keys)?;
            if !me.confirmed(&self.lock, file, &key) {
                bail!(
                    "you have not confirmed the key of {file}, which somebody else made. `caravel secrets rekey` shows who can \
                     read the file, and asks"
                );
            }
            return Ok(key.public);
        }
        if secrets::holds_secrets_if_there(&self.base.join(file))? {
            bail!(
                "{file} holds encrypted secrets, but [secrets.keys] in {CONFIG_FILE} has no key for it. A merge may have \
                 lost it: take {CONFIG_FILE} and {LOCK_FILE} from the commit in which it was encrypted"
            );
        }
        let key = FileKey::generate();
        let lines = key.lines(file, &me.as_reader(), &me)?;
        self.lock.files.insert(file.to_string(), lines);
        (self.config.keys).insert(file.to_string(), key.public.clone());
        Ok(key.public)
    }

    /// `Caravel.toml` and the lock, if the keys of files were changed. The lock comes first, as the other alone would be for a key that nobody has.
    fn key_changes(&self) -> Result<Vec<Change>> {
        let before = settings::config_in(&self.text)?.keys;
        let mut text = self.text.clone();
        for file in before.keys().filter(|f| !self.config.keys.contains_key(*f)) {
            text = settings::without(&text, "keys", file)?;
        }
        for (file, public) in &self.config.keys {
            if before.get(file) != Some(public) {
                text = settings::with(&text, "keys", file, &public.as_str().into())?;
            }
        }
        let mut changes = vec![];
        if self.lock != self.old {
            changes.push(Change {
                path: self.base.join(LOCK_FILE),
                before: self.lock_before.clone(),
                after: self.lock.text()?.into_bytes(),
            });
        }
        if text != self.text {
            changes.push(self.settings(text));
        }
        Ok(changes)
    }

    /// Say what `rekey` would change for these files.
    fn tell_waiting(&self, files: &[&str]) -> Result<()> {
        let (mut gain, mut lose) = (BTreeSet::new(), BTreeSet::new());
        for file in files {
            let (can, should) = (self.lock.readers(file), self.config.readers(file)?);
            let without = |a: &Readers, b: &Readers| -> Vec<String> {
                let names = a.iter().filter(|(name, key)| b.get(*name) != Some(key));
                names.map(|(name, _)| printable(name)).collect()
            };
            gain.extend(without(&should, &can));
            lose.extend(without(&can, &should));
        }
        for (names, what) in [(gain, "lets these read it too"), (lose, "takes it from")] {
            if !names.is_empty() {
                let names = names.into_iter().collect::<Vec<_>>().join(", ");
                complain!("Not applied yet: `caravel secrets rekey` {what}: {names}");
            }
        }
        Ok(())
    }

    /// Who can open a file now, and what is not applied yet.
    fn tell_readers(&self, file: &str) -> Result<()> {
        complain!(
            "its secrets can be read by: {}",
            names(&self.lock.readers(file))
        );
        self.tell_waiting(&[file])
    }
}

/// Make the secrets readable by exactly those that `Caravel.toml` says.
fn rekey(yes: bool, key_file: Option<PathBuf>) -> Result<()> {
    let mut project = Project::here()?;
    if project.config.global.is_empty() {
        bail!("no global key in {CONFIG_FILE} yet. {FIRST_KEY}");
    }
    let keys = Keys::new(key_file);
    let me = match project.lock.global.is_empty() {
        false => project.me(&keys)?,
        true => Me::find(&project.config.global, &keys)?.with_context(|| {
            format!(
                "your key is not in [secrets.global] in {CONFIG_FILE}; one of those that are has to do this: {}",
                names(&project.config.global)
            )
        })?,
    };
    let base = project.base.clone();
    let opened = open_all(&base, &project.config, &project.lock, &keys, me)?;
    let plan = Plan::new(&base, &project.config, &project.lock, Some(&opened))?;
    if plan.is_empty() {
        say!("everything is applied already");
        return Ok(());
    }
    // Before the question, so that it is not asked for nothing.
    let mut changes = plan.carry_out(&base, &mut project.config, &mut project.lock, &opened)?;
    changes.extend(project.key_changes()?);
    let settings = project.base.join(CONFIG_FILE);
    if !changes.iter().any(|change| change.path == settings) {
        // As it is, so that a change of it during the question is noticed.
        changes.push(project.settings(project.text.clone()));
    }

    show(&plan, &project.old);
    let mine = opened.me.as_reader();
    if !project
        .config
        .global
        .values()
        .any(|key| mine.values().any(|m| m == key))
    {
        complain!(
            "\n{} the key that you use here is not a global one after this: you cannot read or change the secrets with it",
            output::warning()
        );
    }
    if !yes {
        if !output::can_ask() {
            bail!("not changing who can read secrets without confirmation; use --yes");
        }
        if !output::agrees("\nGo on? [y/N] ", false)? {
            bail!("nothing changed");
        }
    }
    secrets::commit(&changes)?;
    say!("applied: the secrets can be read by exactly those that {CONFIG_FILE} says");
    Ok(())
}

/// Show who gains and loses access.
fn show(plan: &Plan, old: &Lock) {
    // Whoever can change the repository can ask to be added, so these come first.
    for (name, public) in &plan.global {
        let what = match old.global.get(name) == Some(public) {
            true => {
                "has a global key that you have not confirmed yet, and those can read everything"
            }
            false => "is new in [secrets.global], and will be able to read everything",
        };
        complain!("{} {what}: {}", printable(name), printable(public));
    }
    for (name, public) in &plan.hosts {
        let what = match old.hosts.get(name) == Some(public) {
            true => "is in [secrets.hosts] with a key that you have not confirmed yet",
            false => "is new in [secrets.hosts]",
        };
        complain!("{} {what}: {}", printable(name), printable(public));
    }
    for name in &plan.gone {
        let new = plan.global.contains_key(name) || plan.hosts.contains_key(name);
        match new {
            true => complain!("the old key of {} is taken out", printable(name)),
            false => complain!("{} is taken out", printable(name)),
        }
    }
    for (file, readers) in &plan.unconfirmed {
        complain!(
            "{:<30} has a key that somebody else made. It can be read by: {}",
            printable(file),
            names(readers)
        );
    }
    let mut lost: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for step in &plan.steps {
        if step.gone {
            complain!("{:<30} is gone, and so is its key", printable(&step.file));
            continue;
        }
        let added = step.added.keys().map(|n| match step.removed.contains(n) {
            true => format!("+ {} (new key)", printable(n)),
            false => format!("+ {}", printable(n)),
        });
        let removed = (step.removed.iter())
            .filter(|n| !step.added.contains_key(*n))
            .map(|n| format!("- {}", printable(n)));
        let mut changes: Vec<String> = added.chain(removed).collect();
        let kept: Vec<_> = (step.readers.keys())
            .filter(|n| !step.added.contains_key(*n))
            .map(|n| printable(n))
            .collect();
        if !kept.is_empty() {
            changes.push(format!("(already: {})", kept.join(", ")));
        }
        complain!("{:<30} {}", printable(&step.file), changes.join("  "));
        for name in &step.removed {
            lost.entry(name).or_default().insert(&step.file);
        }
    }
    // Encrypting again does not take back what somebody could read.
    for (name, files) in lost {
        let who = match old.has_new_key(plan, name) {
            true => format!("whoever has the old key of {}", printable(name)),
            false => printable(name),
        };
        complain!(
            "\n{} {who} could read the secrets in these files, and can still open old versions of \
             them, such as those in the history of git. Change the passwords and keys themselves:",
            output::warning()
        );
        for file in files {
            complain!("  {}", printable(file));
        }
    }
}

/// Text from the repository, without what could rewrite the terminal, or make one name look like another.
fn printable(text: &str) -> String {
    output::plain(text, usize::MAX)
}

fn names(readers: &Readers) -> String {
    let names: Vec<_> = readers.keys().map(|n| printable(n)).collect();
    names.join(", ")
}

/// `path` without symlinks or `.`/`..`, even if its last parts do not exist yet.
fn absolute(path: &Path) -> Result<PathBuf> {
    let full = std::env::current_dir()?.join(path);
    let mut out = PathBuf::new();
    for part in full.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => {
                out.push(other);
                if let Ok(real) = out.canonicalize() {
                    out = real;
                }
            }
        }
    }
    Ok(out)
}

/// The file's code with every encrypted value shown as `caravel.encrypt(...)`, and the
/// ciphertext each came from, so unchanged values stay unchanged.
fn reveal(session: &Session, file: &str, code: &str) -> Result<(String, HashMap<String, String>)> {
    let mut originals = HashMap::new();
    let shown = secrets::rewrite(code, |marker| {
        Ok(match marker.kind {
            Kind::Encrypt => code[marker.span.clone()].to_string(),
            Kind::Secret => {
                let plain = session.value(file, &marker.value)?;
                originals.insert(plain.clone(), marker.value.clone());
                format!("caravel.encrypt({})", secrets::quote(&plain))
            }
        })
    })?;
    Ok((shown, originals))
}

const NEW_DATA_FILE: &str = "\
-- Wrap a value in caravel.encrypt(\"...\") to have it encrypted when you save.
return {
}
";

fn edit(file: &Path, key_file: Option<PathBuf>) -> Result<()> {
    let (project, name) = Project::of(file)?;
    if !name.ends_with(".cvl") {
        bail!("edit takes a .cvl data file; for other files use `secrets encrypt --file`");
    }
    // Fail now, not after the editing is done.
    project.config.readers(&name)?;
    let path = project.base.join(&name);
    let before = match path.exists() {
        true => secrets::file_markers(&path)?,
        false => vec![],
    };
    let code = if path.exists() {
        fs::read_to_string(&path)?
    } else {
        NEW_DATA_FILE.to_string()
    };
    let (shown, _) = reveal(&project.session(key_file.clone()), &name, &code)?;

    let scratch = Scratch::new(path.file_name().context("no file name")?.as_ref(), &shown)?;
    let mut edited = scratch.change(&shown)?;
    // Refusing to save must not throw away what was typed.
    while let Err(e) = secrets::markers(&edited) {
        if !output::can_ask() {
            return Err(e.context(format!("{name} was not saved")));
        }
        complain!("{} {e:#}", output::error());
        if !output::agrees("Not saved. Edit it again? [Y/n] ", true)? {
            bail!("{name} was not saved");
        }
        scratch.edit()?;
        edited = scratch.read()?;
    }
    // Never save what the user did not write, not even the template of a new file. Values
    // that were already waiting to be encrypted are reason enough to save.
    if edited == shown && !before.iter().any(|m| m.kind == Kind::Encrypt) {
        say!("no changes; {name} was not written");
        return Ok(());
    }

    // Somebody may have saved the file or given it a new key while the editor was open.
    let (mut project, _) = Project::of(file)?;
    let public = match secrets::markers(&edited)?.is_empty() {
        true => None,
        false => Some(project.key_for(&name, &Keys::new(key_file.clone()))?),
    };
    let before = secrets::read_if_there(&path)?;
    let now = match &before {
        Some(now) => std::str::from_utf8(now).with_context(|| format!("{name} is not text"))?,
        None => NEW_DATA_FILE,
    };
    // The same values, encrypted for another key, are no reason to stop.
    let (shown_now, originals) = reveal(&project.session(key_file), &name, now)?;
    if shown_now != shown {
        let question =
            format!("{name} was changed in the meantime. Replace that with yours? [y/N] ");
        if !output::can_ask() || !output::agrees(&question, false)? {
            bail!("{name} was changed in the meantime, so it was not saved");
        }
    }
    let saved = secrets::rewrite(&edited, |marker| {
        Ok(match marker.kind {
            // Pasted from `secrets encrypt`: keep it.
            Kind::Secret => edited[marker.span.clone()].to_string(),
            Kind::Encrypt => {
                let public = public.as_ref().context("the file has no key")?;
                match originals.get(&marker.value) {
                    Some(unchanged) => secrets::secret_call(unchanged),
                    None => {
                        let value = encrypt_value(&name, public, &marker.value)?;
                        secrets::secret_call(&value)
                    }
                }
            }
        })
    })?;
    // The keys first, as a value for a key that is not there could not be opened.
    let mut changes = project.key_changes()?;
    changes.push(Change {
        path,
        before,
        after: saved.into_bytes(),
    });
    secrets::commit(&changes)?;
    say!("saved {name}");
    match public {
        Some(_) => project.tell_readers(&name),
        None => Ok(()),
    }
}

/// Encrypt a value, and warn of one that Caravel cannot hide well.
fn encrypt_value(name: &str, public: &str, plain: &str) -> Result<String> {
    let why = match plain.trim().len() {
        0..secrets::SHORTEST => "is too short to be hidden in output and reports",
        secrets::SHORTEST..8 => {
            "has fewer than 8 characters, so other output can have the same text by chance, which is then hidden too"
        }
        _ => "",
    };
    if !why.is_empty() {
        complain!("{} a value in {} {why}", output::warning(), printable(name));
    }
    secrets::encrypt_value(name, public, plain)
}

/// Encrypt the `caravel.encrypt(...)` values in `files`, or in the whole project. Nothing
/// is written unless all of them can be.
fn encrypt_waiting(files: &[PathBuf], keys: &Keys) -> Result<()> {
    let (mut project, names) = if files.is_empty() {
        let project = Project::here()?;
        let names = secrets::secret_files(&project.base)?;
        (project, names)
    } else {
        let mut projects = files.iter().map(|f| Project::of(f));
        let (project, first) = projects.next().context("no files")??;
        let mut names = vec![first];
        for other in projects {
            let (other, name) = other?;
            if other.base != project.base {
                bail!("these files are in different projects");
            }
            names.push(name);
        }
        names.sort();
        names.dedup();
        if let Some(name) = names.iter().find(|n| !n.ends_with(".cvl")) {
            bail!("{name} is not a .cvl file; for a whole file use --file and --to");
        }
        (project, names)
    };

    let mut done = vec![];
    let mut writes = vec![];
    for name in names.iter().filter(|n| n.ends_with(".cvl")) {
        let path = project.base.join(name);
        let code = fs::read_to_string(&path).with_context(|| format!("reading {name}"))?;
        let markers = secrets::markers(&code).with_context(|| path.display().to_string())?;
        let count = markers.iter().filter(|m| m.kind == Kind::Encrypt).count();
        if count == 0 {
            continue;
        }
        let public = project.key_for(name, keys)?;
        let after = secrets::rewrite(&code, |marker| {
            Ok(match marker.kind {
                Kind::Secret => code[marker.span.clone()].to_string(),
                Kind::Encrypt => {
                    secrets::secret_call(&encrypt_value(name, &public, &marker.value)?)
                }
            })
        })?;
        writes.push(Change {
            path,
            before: Some(code.into_bytes()),
            after: after.into_bytes(),
        });
        done.push((name, count));
    }
    if done.is_empty() {
        say!("nothing is waiting to be encrypted");
        return Ok(());
    }
    // The keys first, as a value for a key that is not there could not be opened.
    let mut changes = project.key_changes()?;
    changes.extend(writes);
    secrets::commit(&changes)?;
    for (name, count) in &done {
        let values = if *count == 1 { "value" } else { "values" };
        let readers = project.lock.readers(name);
        say!(
            "{:<30} {count} {values} encrypted, can be read by: {}",
            printable(name),
            self::names(&readers)
        );
    }
    let files: Vec<&str> = done.iter().map(|(name, _)| name.as_str()).collect();
    project.tell_waiting(&files)
}

/// Encrypt one string to paste into `destination`, or a file into it.
fn encrypt(
    destination: &Path,
    string: Option<String>,
    file: Option<PathBuf>,
    keys: &Keys,
) -> Result<()> {
    let (mut project, name) = Project::of(destination)?;
    let encrypted_file = name.ends_with(&format!(".{ENCRYPTED_EXTENSION}"));
    if file.is_some() && !encrypted_file {
        bail!("an encrypted file must end in .{ENCRYPTED_EXTENSION}: {name}");
    }
    if file.is_none() && !name.ends_with(".cvl") {
        bail!("a string is pasted into a .cvl file; give that file with --to");
    }
    project.config.readers(&name)?;
    let plain = match (&file, string) {
        (Some(file), _) => fs::read(file).with_context(|| format!("reading {}", file.display()))?,
        (None, Some(text)) => text.into_bytes(),
        (None, None) if output::can_ask() => {
            rpassword::prompt_password("value to encrypt: ")?.into_bytes()
        }
        (None, None) => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text.strip_suffix('\n').unwrap_or(&text).as_bytes().to_vec()
        }
    };
    let public = project.key_for(&name, keys)?;
    let mut changes = project.key_changes()?;
    if file.is_some() {
        let path = project.base.join(&name);
        changes.push(Change {
            before: secrets::read_if_there(&path)?,
            after: secrets::encrypt_bytes(&name, &public, &plain)?,
            path,
        });
        secrets::commit(&changes)?;
        say!("wrote {name}");
    } else {
        let value = encrypt_value(&name, &public, &String::from_utf8(plain)?)?;
        secrets::commit(&changes)?;
        output::data(format!("\"{value}\"\n").as_bytes())?;
    }
    project.tell_readers(&name)
}

fn decrypt(
    file: &Path,
    string: Option<String>,
    out: Option<PathBuf>,
    key_file: Option<PathBuf>,
) -> Result<()> {
    let (project, name) = Project::of(file)?;
    let session = project.session(key_file);
    let plain = match string {
        Some(value) => session.value(&name, &value)?.into_bytes(),
        None if name.ends_with(&format!(".{ENCRYPTED_EXTENSION}")) => {
            session.file(&project.base.join(&name))?
        }
        None => {
            let code = fs::read_to_string(project.base.join(&name))?;
            reveal(&session, &name, &code)?.0.into_bytes()
        }
    };
    match out {
        Some(out) => {
            output::write_file(&out, &plain, 0o600)?;
        }
        None => output::data(&plain)?,
    }
    Ok(())
}
