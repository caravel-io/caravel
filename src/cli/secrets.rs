//! `caravel secrets`: keys, encrypted values and files, and who can read them.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};

mod keys;
mod readers;
mod settings;

use super::scratch::Scratch;
use super::{Format, KeyFile};
use crate::output;
use crate::project::{CONFIG_FILE, find_base, secrets_config};
use crate::secrets::access::{self, FileKey, Step, Unlock, with_unlock};
use crate::secrets::{
    self, Change, Config, ENCRYPTED_EXTENSION, Keys, Kind, Readers, SECRETS_FILE, Session,
};

const REKEY: &str = "Encrypt the secrets for exactly those who should read them.

  caravel secrets rekey

`admin`, `host`, `share` and `unshare` do this by themselves. Run it after you changed secrets.toml, or
[tags] in Caravel.toml, by hand, after you renamed a file with secrets, and after a merge.

It compares each file with secrets.toml, shows which ones are for others than it says, and asks
before it does anything. It takes the key of somebody who can open these files.

It cannot tell who was able to read a file before, so each of these files gets a new key. If you took
somebody out, also change the passwords themselves: old versions of the files can still be opened,
such as those in the history of git. `remove` and `unshare` show which ones.";

/// How a command that changes who can read something does that.
#[derive(Args)]
pub struct Apply {
    /// Do it without asking
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    key: KeyFile,
    /// The public key came from the input, as in `... | caravel secrets host add web1 -`, so a question has to be asked on the terminal itself.
    #[arg(skip)]
    piped: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// The key of this machine, or your own
    #[command(subcommand)]
    Key(keys::Command),
    /// The hosts that have a key, and so can read their secrets
    #[command(subcommand)]
    Host(readers::Hosts),
    /// The people who can read and change every secret
    #[command(subcommand)]
    Admin(readers::Admins),
    /// Let hosts or tags read a file
    #[command(long_about = readers::SHARE)]
    Share {
        /// The file, such as data/smtp.cvl. It need not exist yet
        file: PathBuf,
        /// Hosts such as web1, patterns such as 'web*', and tags such as @db
        #[arg(required = true, value_name = "HOST|@TAG")]
        readers: Vec<String>,
        #[command(flatten)]
        apply: Apply,
    },
    /// Take back what `share` gave
    #[command(long_about = readers::UNSHARE)]
    Unshare {
        /// The file, as in `share`
        file: PathBuf,
        /// What to take out of its list
        #[arg(required = true, value_name = "HOST|@TAG")]
        readers: Vec<String>,
        #[command(flatten)]
        apply: Apply,
    },
    /// Encrypt the secrets for those that secrets.toml says, after a change by hand
    #[command(long_about = REKEY)]
    Rekey {
        #[command(flatten)]
        apply: Apply,
    },
    /// Show who can read what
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
        Command::Admin(command) => readers::admins(command)?,
        Command::Share {
            file,
            readers,
            apply,
        } => readers::share(&file, &readers, apply)?,
        Command::Unshare {
            file,
            readers,
            apply,
        } => readers::unshare(&file, &readers, apply)?,
        Command::Rekey { apply } => rekey(apply)?,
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
    /// `secrets.toml` as it is, if there is one.
    before: Option<Vec<u8>>,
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
        Ok(Self {
            before: secrets::read_if_there(&base.join(SECRETS_FILE))?,
            config: secrets_config(&base)?,
            base,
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

    /// The text of `secrets.toml`.
    fn text(&self) -> Result<&str> {
        let text = std::str::from_utf8(self.before.as_deref().unwrap_or_default());
        text.with_context(|| format!("{SECRETS_FILE} is not text"))
    }

    fn session(&self, key_file: Option<PathBuf>) -> Rc<Session> {
        Session::new(&self.base, key_file)
    }

    /// Replace `secrets.toml`, and encrypt every file anew whose readers are others after that. All of it, or nothing.
    fn change(&self, text: &str, apply: Apply) -> Result<()> {
        let config = Config::parse(text, self.config.tags.clone())?;
        // Found before the question, so that it is not asked for nothing.
        let keys = Keys::new(apply.key.key_file);
        let steps = access::steps(&self.base, &config, &self.config)?;
        let mut changes = vec![];
        for step in &steps {
            changes.push(access::carry_out(&self.base, step, &keys)?);
        }
        // Also if it stays as it is, so that a change of it during the question is noticed.
        changes.push(Change {
            path: self.base.join(SECRETS_FILE),
            before: self.before.clone(),
            after: text.as_bytes().to_vec(),
        });
        if !steps.is_empty() {
            show(&steps, &config);
            if !apply.yes {
                let question = "\nGo on? [y/N] ";
                let answer = match (output::can_ask(), apply.piped) {
                    (true, _) => output::ask(question).ok(),
                    (false, true) => output::ask_on_terminal(question).ok(),
                    (false, false) => None,
                };
                let Some(answer) = answer else {
                    bail!("not changing who can read secrets without confirmation; use --yes");
                };
                if !output::is_yes(&answer, false) {
                    bail!("nothing changed");
                }
            }
        }
        secrets::commit(&changes)?;
        if self.before.is_none() {
            say!(
                "created {SECRETS_FILE}, which says who can read the secrets: it holds only public keys, and is safe to commit"
            );
        }
        Ok(())
    }

    /// Who can read a file once it is encrypted.
    fn tell_readers(&self, file: &str) -> Result<()> {
        let readers = self.config.readers(file)?;
        complain!(
            "its secrets can be read by: {}",
            self.config.hosts_in(&readers)
        );
        self.tell_doubt(file, &readers);
        Ok(())
    }

    fn tell_doubt(&self, file: &str, readers: &Readers) {
        if readers.len() == self.config.admins.len() {
            complain!(
                "{} {}",
                output::warning(),
                printable(&secrets::nobody(file))
            );
        }
    }

    /// An error if any file is for others than `secrets.toml` says. Somebody may have changed that by hand, and a secret that is
    /// written now would be for whoever they added, also in a new file, before `rekey` has shown who that is.
    fn needs_no_rekey(&self) -> Result<()> {
        if let Some(file) = secrets::out_of_date(&self.base, &self.config)? {
            bail!(
                "{} is still encrypted for others than {SECRETS_FILE} says: run `caravel secrets rekey` first",
                printable(&file)
            );
        }
        Ok(())
    }

    /// The key for the secrets in `code`, which is that of `file`, and the call that has it. A new one takes no private key.
    fn key_for(&self, file: &str, code: &str, keys: &Keys) -> Result<(FileKey, String)> {
        let readers = self.config.readers(file)?;
        if let Some(unlock) = Unlock::find(code).with_context(|| file.to_string())? {
            let key = unlock.open(&self.base, file, keys)?;
            return Ok((key, code[unlock.span].to_string()));
        }
        if secrets::markers(code)?
            .iter()
            .any(|m| m.kind == Kind::Secret)
        {
            bail!(access::no_unlock(file));
        }
        let key = FileKey::generate();
        let call = key.unlock_for(&readers)?;
        Ok((key, call))
    }
}

/// Encrypt the secrets for those that `secrets.toml` says.
fn rekey(apply: Apply) -> Result<()> {
    let project = Project::here()?;
    if project.config.admins.is_empty() {
        bail!("no admin in {SECRETS_FILE} yet. {}", secrets::FIRST_KEY);
    }
    if access::steps(&project.base, &project.config, &project.config)?.is_empty() {
        say!("every secret is encrypted for those that {SECRETS_FILE} says already");
        return Ok(());
    }
    project.change(project.text()?, apply)?;
    say!("every secret is encrypted for those that {SECRETS_FILE} says");
    Ok(())
}

/// Show who gains and loses access. `config` is what `secrets.toml` will say.
fn show(steps: &[Step], config: &Config) {
    // Nobody can say who is new then, so an admin that should not be there has to be seen here.
    if steps.iter().any(|step| step.known.is_none()) {
        complain!(
            "admins, who can read every file: {}\n",
            names(&config.admins)
        );
    }
    let mut lost: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for step in steps {
        let changes = match &step.known {
            None => format!("now only for: {}", config.hosts_in(&step.readers)),
            Some((gained, gone)) => {
                let added = gained.keys().map(|n| match gone.contains_key(n) {
                    true => format!("+ {} (new key)", printable(n)),
                    false if config.admins.contains_key(n) => format!("+ {} (admin)", printable(n)),
                    false => format!("+ {}", printable(n)),
                });
                let removed = gone.keys().filter(|n| !gained.contains_key(*n));
                let removed = removed.map(|n| format!("- {}", printable(n)));
                let kept: Vec<_> = (step.readers.keys())
                    .filter(|n| !gained.contains_key(*n) && !config.admins.contains_key(*n))
                    .map(|n| printable(n))
                    .collect();
                let already = format!("(already: {})", kept.join(", "));
                let already = (!kept.is_empty()).then_some(already);
                let parts: Vec<_> = added.chain(removed).chain(already).collect();
                parts.join("  ")
            }
        };
        complain!("{:<30} {changes}", printable(&step.file));
        for name in step.lost() {
            lost.entry(name).or_default().push(&step.file);
        }
    }
    // Encrypting again does not take back what somebody could read.
    for (name, files) in lost {
        let replaced = steps.iter().any(|step| step.readers.contains_key(name))
            && (steps.iter()).any(|step| step.gained().any(|n| n == name));
        let who = match replaced {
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
    if steps.iter().any(|step| step.known.is_none()) {
        complain!(
            "\nIf somebody lost access to a file that is `now only for` others, change the passwords in it too."
        );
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
    if let Some(unlock) = Unlock::find(code).with_context(|| file.to_string())? {
        session.unlock(file, unlock.key);
    }
    // Its key is nothing to look at, or to change.
    let code = &with_unlock(code, None)?;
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
    project.needs_no_rekey()?;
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
    let (project, _) = Project::of(file)?;
    let before = secrets::read_if_there(&path)?;
    let now = match &before {
        Some(now) => std::str::from_utf8(now).with_context(|| format!("{name} is not text"))?,
        None => NEW_DATA_FILE,
    };
    project.needs_no_rekey()?;
    // The same values, encrypted for another key, are no reason to stop.
    let (shown_now, originals) = reveal(&project.session(key_file.clone()), &name, now)?;
    if shown_now != shown {
        let question =
            format!("{name} was changed in the meantime. Replace that with yours? [y/N] ");
        if !output::can_ask() || !output::agrees(&question, false)? {
            bail!("{name} was changed in the meantime, so it was not saved");
        }
    }
    // One that somebody copied in is for other secrets.
    let edited = with_unlock(&edited, None)?;
    let key = match secrets::markers(&edited)?.is_empty() {
        true => None,
        false => Some(project.key_for(&name, now, &Keys::new(key_file))?),
    };
    let saved = secrets::rewrite(&edited, |marker| {
        Ok(match marker.kind {
            // Pasted from `secrets encrypt`: keep it.
            Kind::Secret => edited[marker.span.clone()].to_string(),
            Kind::Encrypt => {
                let (key, _) = key.as_ref().context("the file has no key")?;
                match originals.get(&marker.value) {
                    Some(unchanged) => secrets::secret_call(unchanged),
                    None => secrets::secret_call(&encrypt_value(&name, key, &marker.value)?),
                }
            }
        })
    })?;
    let call = key.as_ref().map(|(_, call)| call.as_str());
    secrets::commit(&[Change {
        path,
        before,
        after: with_unlock(&saved, call)?.into_bytes(),
    }])?;
    say!("saved {name}");
    match key {
        Some(_) => project.tell_readers(&name),
        None => Ok(()),
    }
}

/// Encrypt a value, and warn of one that Caravel cannot hide well.
fn encrypt_value(name: &str, key: &FileKey, plain: &str) -> Result<String> {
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
    key.encrypt(plain)
}

/// Encrypt the `caravel.encrypt(...)` values in `files`, or in the whole project. Nothing
/// is written unless all of them can be.
fn encrypt_waiting(files: &[PathBuf], keys: &Keys) -> Result<()> {
    let (project, names) = if files.is_empty() {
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
        if done.is_empty() {
            project.needs_no_rekey()?;
        }
        let (key, call) = project.key_for(name, &code, keys)?;
        let after = secrets::rewrite(&code, |marker| {
            Ok(match marker.kind {
                Kind::Secret => code[marker.span.clone()].to_string(),
                Kind::Encrypt => secrets::secret_call(&encrypt_value(name, &key, &marker.value)?),
            })
        })?;
        // One that is there stays where it is.
        let after = match Unlock::find(&code)? {
            Some(_) => after,
            None => with_unlock(&after, Some(&call))?,
        };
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
    secrets::commit(&writes)?;
    for (name, count) in &done {
        let values = if *count == 1 { "value" } else { "values" };
        let readers = project.config.readers(name)?;
        say!(
            "{:<30} {count} {values} encrypted, can be read by: {}",
            printable(name),
            project.config.hosts_in(&readers)
        );
        project.tell_doubt(name, &readers);
    }
    Ok(())
}

/// Encrypt one string to paste into `destination`, or a file into it.
fn encrypt(
    destination: &Path,
    string: Option<String>,
    file: Option<PathBuf>,
    keys: &Keys,
) -> Result<()> {
    let (project, name) = Project::of(destination)?;
    let encrypted_file = name.ends_with(&format!(".{ENCRYPTED_EXTENSION}"));
    if file.is_some() && !encrypted_file {
        bail!("an encrypted file must end in .{ENCRYPTED_EXTENSION}: {name}");
    }
    if file.is_none() && !name.ends_with(".cvl") {
        bail!("a string is pasted into a .cvl file; give that file with --to");
    }
    let readers = project.config.readers(&name)?;
    project.needs_no_rekey()?;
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
    let path = project.base.join(&name);
    let before = secrets::read_if_there(&path)?;
    if file.is_some() {
        let after = access::encrypt_file(&plain, &readers)?;
        secrets::commit(&[Change {
            path,
            before,
            after,
        }])?;
        say!("wrote {name}");
    } else {
        let code = match &before {
            Some(code) => {
                std::str::from_utf8(code).with_context(|| format!("{name} is not text"))?
            }
            None => NEW_DATA_FILE,
        };
        let (key, call) = project.key_for(&name, code, keys)?;
        let value = encrypt_value(&name, &key, &String::from_utf8(plain)?)?;
        if Unlock::find(code)?.is_none() {
            // The value is of no use without the key.
            secrets::commit(&[Change {
                path,
                after: with_unlock(code, Some(&call))?.into_bytes(),
                before,
            }])?;
            complain!("put the key of its secrets in {name}");
        }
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
        Some(value) => {
            let code = fs::read_to_string(project.base.join(&name))?;
            reveal(&session, &name, &code)?;
            session.value(&name, &value)?.into_bytes()
        }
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
