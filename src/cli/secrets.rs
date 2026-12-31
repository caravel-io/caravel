//! `caravel secrets`: keys, encrypted values and files, and who can read them.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

mod keys;
mod readers;

use super::scratch::Scratch;
use super::{Format, KeyFile};
use crate::output;
use crate::project::{CONFIG_FILE, find_base, secrets_config};
use crate::secrets::{self, Config, ENCRYPTED_EXTENSION, Keys, Kind, Readers, Session, Step};

const INIT: &str = "Set up secrets in this project, with yourself as the first admin.

  caravel secrets init --name anne

It makes your key in ~/.config/caravel/key.txt, unless you have one, and writes its public half to
[secrets.admins] in Caravel.toml. An admin can read and change every secret of the project. Keep a
copy of the key somewhere safe: without the key of an admin, nobody can change the secrets.

In a project that has admins, one of them has to add you, with `caravel secrets admin add`.";

const SYNC: &str =
    "Encrypt secrets again for the right readers, after editing Caravel.toml by hand.

It shows who gets access to what and who loses it, and asks before it gives access to anyone. Only
an admin can do this. `caravel secrets host` and `caravel secrets admin` do it by themselves; it is
for changes to [secrets.shared], and for after a merge.";

#[derive(Subcommand)]
pub enum Command {
    /// Set up secrets in this project, with yourself as the first admin
    #[command(long_about = INIT)]
    Init {
        /// Your name in [secrets.admins]; defaults to your user name
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        key: KeyFile,
    },
    /// The key of this machine, or your own
    #[command(subcommand)]
    Key(keys::Command),
    /// The hosts that have a key, and so can read their secrets
    #[command(subcommand)]
    Host(readers::Hosts),
    /// The people who can read and change every secret
    #[command(subcommand)]
    Admin(readers::Admins),
    /// Show who can read what, and what is out of date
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
        /// Grant new readers access without asking
        #[arg(long)]
        yes: bool,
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
        #[arg(long = "for", value_name = "FILE")]
        destination: Option<PathBuf>,
        /// The text to encrypt; asked for if omitted. It may stay in your shell history
        #[arg(long, conflicts_with = "file", requires = "destination")]
        string: Option<String>,
        /// A file to encrypt into the destination, which must end in .age
        #[arg(long, requires = "destination")]
        file: Option<PathBuf>,
        /// Grant new readers access without asking
        #[arg(long)]
        yes: bool,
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
    /// Encrypt secrets again for the right readers, after editing Caravel.toml by hand
    #[command(long_about = SYNC)]
    Sync {
        /// Grant new readers access without asking
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        key: KeyFile,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::Init { name, key } => init(name, key.key_file)?,
        Command::Key(command) => keys::run(command)?,
        Command::Host(command) => readers::hosts(command)?,
        Command::Admin(command) => readers::admins(command)?,
        Command::Status { output } => readers::status(output)?,
        Command::Edit { file, yes, key } => edit(&file, yes, key.key_file)?,
        Command::Encrypt {
            waiting,
            destination,
            string,
            file,
            yes,
            key,
        } => match destination {
            Some(destination) => encrypt(&destination, string, file, yes, key.key_file)?,
            None => encrypt_waiting(&waiting, yes, key.key_file.as_deref())?,
        },
        Command::Decrypt {
            file,
            string,
            out,
            key,
        } => decrypt(&file, string, out, key.key_file)?,
        Command::Sync { yes, key } => {
            let project = Project::here()?;
            project.sync(yes, key.key_file.as_deref())?;
        }
    }
    Ok(true)
}

/// The code directory a secret command works in.
struct Project {
    base: PathBuf,
    config: Config,
}

impl Project {
    /// The nearest directory at or above `start` with a `Caravel.toml`.
    fn containing(start: &Path) -> Result<Self> {
        let start = absolute(start)?;
        let base = find_base(&start)?.with_context(|| {
            format!(
                "no {CONFIG_FILE} at or above {}; run `caravel secrets init`",
                start.display()
            )
        })?;
        let config = secrets_config(&base)?;
        Ok(Self { base, config })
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

    /// Bring the whole lock up to date.
    fn sync(&self, yes: bool, key_file: Option<&Path>) -> Result<()> {
        let steps = secrets::plan(&self.base, &self.config)?;
        if steps.is_empty() {
            say!("{} is up to date", secrets::LOCK_FILE);
            return Ok(());
        }
        self.apply_steps(&steps, yes, key_file)
    }

    /// Change the lock. New readers are shown and confirmed first: anyone who can change
    /// the repository can ask to be added.
    fn apply_steps(&self, steps: &[Step], yes: bool, key_file: Option<&Path>) -> Result<()> {
        if show_steps(steps) && !yes {
            show_new_keys(steps);
            if !output::can_ask() {
                bail!("not granting access without confirmation; use --yes");
            }
            agreed(&output::ask("Continue? [y/N] ")?)?;
        }
        let keys = Keys::new(key_file.map(Path::to_path_buf));
        secrets::commit(&secrets::prepare(&self.base, steps, &keys)?)?;
        complain!("updated {}", secrets::LOCK_FILE);
        Ok(())
    }

    fn session(&self, key_file: Option<PathBuf>) -> Rc<Session> {
        Session::new(&self.base, key_file)
    }

    /// Who to encrypt to for `file`, after bringing what it already holds up to date.
    fn prepare(&self, file: &str, yes: bool, key_file: Option<&Path>) -> Result<Readers> {
        let lock = secrets::read_lock(&self.base)?;
        if let Some(step) = secrets::step_for(&self.base, &lock, &self.config, file)? {
            self.apply_steps(&[step], yes, key_file)?;
        }
        self.config.readers(file)
    }
}

/// Show who gets access to each file, and who loses it. Returns whether anyone gets any.
fn show_steps(steps: &[Step]) -> bool {
    for step in steps {
        let added = step.added.keys().map(|n| {
            let new_key = if step.removed.contains(n) {
                " (new key)"
            } else {
                ""
            };
            format!("+ {}{new_key}", printable(n))
        });
        let removed = step.removed.iter().filter(|n| !step.added.contains_key(*n));
        let removed = removed.map(|n| format!("- {}", printable(n)));
        let mut changes: Vec<String> = added.chain(removed).collect();
        // The lock can be edited to make a new reader look like an old one, so
        // everyone is listed.
        let kept: Vec<_> = step
            .readers
            .keys()
            .filter(|n| !step.added.contains_key(*n))
            .map(|n| printable(n))
            .collect();
        if !kept.is_empty() {
            changes.push(format!("(already: {})", kept.join(", ")));
        }
        complain!("{:<30} {}", printable(&step.file), changes.join("  "));
    }
    steps.iter().any(|step| !step.added.is_empty())
}

fn show_new_keys(steps: &[Step]) {
    complain!("\nThese public keys will be able to read what is marked +:");
    let new: BTreeMap<_, _> = steps.iter().flat_map(|s| &s.added).collect();
    for (name, public) in new {
        complain!("  {:<12} {}", printable(name), printable(public));
    }
}

/// Go on only after a clear yes.
fn agreed(answer: &str) -> Result<()> {
    if !output::is_yes(answer, false) {
        bail!("nothing changed");
    }
    Ok(())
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

fn init(name: Option<String>, key_file: Option<PathBuf>) -> Result<()> {
    let name = name
        .or_else(|| std::env::var("SUDO_USER").ok())
        .or_else(|| std::env::var("USER").ok())
        .context("cannot tell your user name; use --name")?;
    readers::check_name(readers::Group::Admins, &name)?;
    let here = std::env::current_dir()?;
    let base = find_base(&here)?.unwrap_or(here);
    let path = match key_file {
        Some(path) => path,
        None => secrets::user_key_file().context("no home directory; use --key-file")?,
    };
    let admins = secrets_config(&base)?.admins;
    let public = keys::ensure(&path)?;
    match admins.get(&name) {
        Some(existing) if *existing == public => {
            say!("{name:?} is already an admin");
            return Ok(());
        }
        Some(_) => bail!("{name:?} is already an admin with a different key"),
        // Being in the list gives nothing until an admin encrypts for the new key, and whoever
        // syncs next should not find a stranger there.
        None if !admins.is_empty() => bail!(
            "this project has admins already: {}. One of them has to add you, with \
             `caravel secrets admin add {name} {public}`",
            names(&admins)
        ),
        None => {}
    }
    let config = base.join(CONFIG_FILE);
    let before = secrets::read_if_there(&config)?;
    let text = String::from_utf8(before.clone().unwrap_or_default())
        .with_context(|| format!("{} is not text", config.display()))?;
    let after = readers::with_key(&text, readers::Group::Admins, &name, &public)?;
    secrets::commit(&[secrets::Change {
        path: config.clone(),
        before,
        after: after.into_bytes(),
    }])?;
    say!("added {name:?} to [secrets.admins] in {}", config.display());
    Ok(())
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

fn edit(file: &Path, yes: bool, key_file: Option<PathBuf>) -> Result<()> {
    let (project, name) = Project::of(file)?;
    if !name.ends_with(".cvl") {
        bail!("edit takes a .cvl data file; for other files use `secrets encrypt --file`");
    }
    // Fail now, not after the editing is done. A file whose readers have changed is
    // brought up to date first, so that every value has the same readers.
    let path = project.base.join(&name);
    let before = match path.exists() {
        true => secrets::file_markers(&path)?,
        false => vec![],
    };
    if before.iter().any(|m| m.kind == Kind::Secret) {
        project.prepare(&name, yes, key_file.as_deref())?;
    } else {
        project.config.readers(&name)?;
    }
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

    // Somebody may have saved the file or taken a reader away while the editor was open.
    let (project, _) = Project::of(file)?;
    let readers = if secrets::markers(&edited)?.is_empty() {
        None
    } else {
        Some(project.prepare(&name, yes, key_file.as_deref())?)
    };
    let before = secrets::read_if_there(&path)?;
    let now = match &before {
        Some(now) => std::str::from_utf8(now).with_context(|| format!("{name} is not text"))?,
        None => NEW_DATA_FILE,
    };
    // The same values, encrypted for others, are no reason to stop.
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
                let readers = readers.as_ref().context("nobody can read this file")?;
                match originals.get(&marker.value) {
                    Some(unchanged) => secrets::secret_call(unchanged),
                    None => {
                        let value = encrypt_value(&name, readers, &marker.value)?;
                        secrets::secret_call(&value)
                    }
                }
            }
        })
    })?;
    secrets::commit(&[secrets::Change {
        path,
        before,
        after: saved.into_bytes(),
    }])?;
    say!("saved {name}");
    if let Some(readers) = &readers {
        complain!("its secrets can be read by: {}", names(readers));
    }
    Ok(())
}

/// Encrypt a value, and warn of one that Caravel cannot hide well.
fn encrypt_value(name: &str, readers: &Readers, plain: &str) -> Result<String> {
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
    secrets::encrypt_value(name, readers, plain)
}

/// Encrypt the `caravel.encrypt(...)` values in `files`, or in the whole project. Nothing
/// is written unless all of them can be.
fn encrypt_waiting(files: &[PathBuf], yes: bool, key_file: Option<&Path>) -> Result<()> {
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
            bail!("{name} is not a .cvl file; for a whole file use --for and --file");
        }
        (project, names)
    };

    let lock = secrets::read_lock(&project.base)?;
    let mut waiting = vec![];
    let mut steps = vec![];
    for name in names.iter().filter(|n| n.ends_with(".cvl")) {
        let count = secrets::file_markers(&project.base.join(name))?
            .iter()
            .filter(|m| m.kind == Kind::Encrypt)
            .count();
        if count == 0 {
            continue;
        }
        let readers = project.config.readers(name)?;
        for (reader, key) in &readers {
            secrets::parse_recipient(reader, key)?;
        }
        steps.extend(secrets::step_for(
            &project.base,
            &lock,
            &project.config,
            name,
        )?);
        waiting.push((name, count, readers));
    }
    if waiting.is_empty() {
        say!("nothing is waiting to be encrypted");
        return Ok(());
    }
    if !steps.is_empty() {
        project.apply_steps(&steps, yes, key_file)?;
    }

    let mut writes = vec![];
    for (name, _, readers) in &waiting {
        let path = project.base.join(name);
        let code = fs::read_to_string(&path)?;
        let code = secrets::rewrite(&code, |marker| {
            Ok(match marker.kind {
                Kind::Secret => code[marker.span.clone()].to_string(),
                Kind::Encrypt => {
                    let value = encrypt_value(name, readers, &marker.value)?;
                    secrets::secret_call(&value)
                }
            })
        })?;
        writes.push((path, code));
    }
    for (path, code) in writes {
        secrets::write_atomically(&path, code.as_bytes())?;
    }
    for (name, count, readers) in &waiting {
        let values = if *count == 1 { "value" } else { "values" };
        say!(
            "{:<30} {count} {values} encrypted, can be read by: {}",
            printable(name),
            self::names(readers)
        );
    }
    Ok(())
}

/// Encrypt one string to paste into `destination`, or a file into it.
fn encrypt(
    destination: &Path,
    string: Option<String>,
    file: Option<PathBuf>,
    yes: bool,
    key_file: Option<PathBuf>,
) -> Result<()> {
    let (project, name) = Project::of(destination)?;
    let encrypted_file = name.ends_with(&format!(".{ENCRYPTED_EXTENSION}"));
    if file.is_some() && !encrypted_file {
        bail!("an encrypted file must end in .{ENCRYPTED_EXTENSION}: {name}");
    }
    if file.is_none() && !name.ends_with(".cvl") {
        bail!("a string is pasted into a .cvl file; give that file with --for");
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
    let readers = project.prepare(&name, yes, key_file.as_deref())?;
    if file.is_some() {
        let path = project.base.join(&name);
        secrets::write_atomically(&path, &secrets::encrypt_bytes(&name, &readers, &plain)?)?;
        say!("wrote {name}");
    } else {
        let value = encrypt_value(&name, &readers, &String::from_utf8(plain)?)?;
        output::data(format!("\"{value}\"\n").as_bytes())?;
    }
    complain!("it can be read by: {}", names(&readers));
    Ok(())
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
