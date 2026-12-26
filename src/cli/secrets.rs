//! `caravel secrets`: keys, encrypted values and files, and who can read them.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{IsTerminal, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command as Process;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

use super::KeyFile;
use crate::output;
use crate::project::{CONFIG_FILE, secrets_config};
use crate::secrets::{self, Config, ENCRYPTED_EXTENSION, Keys, Kind, Readers, Session, Step};

#[derive(Subcommand)]
pub enum Command {
    /// Set up secrets in this project, with yourself as an admin
    Init {
        /// Your name in [secrets.admins]; defaults to your user name
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        key: KeyFile,
    },
    /// Make a private key, or show the public key of the one you have
    Keygen {
        #[command(flatten)]
        key: KeyFile,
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
    /// Encrypt secrets again for the right readers, after changing Caravel.toml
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
        Command::Keygen { key } => keygen(key.key_file)?,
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
        let base = start
            .ancestors()
            .find(|d| d.join(CONFIG_FILE).is_file())
            .with_context(|| {
                format!(
                    "no {CONFIG_FILE} at or above {}; run `caravel secrets init`",
                    start.display()
                )
            })?
            .to_path_buf();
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
        let mut grants = false;
        for step in steps {
            let added = step.added.keys().map(|n| format!("+ {}", printable(n)));
            let removed = step.removed.iter().map(|n| format!("- {}", printable(n)));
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
            grants |= !step.added.is_empty();
        }
        if grants && !yes {
            complain!("\nThese public keys will be able to read what is marked +:");
            let new: BTreeMap<_, _> = steps.iter().flat_map(|s| &s.added).collect();
            for (name, public) in new {
                complain!("  {:<12} {}", printable(name), printable(public));
            }
            if !std::io::stdin().is_terminal() {
                bail!("not granting access without confirmation; use --yes");
            }
            output::prompt("Continue? [y/N] ");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                bail!("nothing changed");
            }
        }
        let key_file = key_file
            .map(Path::to_path_buf)
            .or_else(|| self.config.key_file.as_ref().map(|p| self.base.join(p)));
        secrets::sync(&self.base, steps, &Keys::new(key_file))?;
        complain!("updated {}", secrets::LOCK_FILE);
        Ok(())
    }

    fn session(&self, key_file: Option<PathBuf>) -> Rc<Session> {
        Session::new(&self.base, &self.config, key_file)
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

/// Text from the repository, without control characters that could rewrite the terminal.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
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

fn default_new_key() -> Result<PathBuf> {
    if nix::unistd::geteuid().is_root() {
        return Ok(PathBuf::from(secrets::HOST_KEY_FILE));
    }
    secrets::user_key_file().context("no home directory; use --key-file")
}

/// The public key in `path`, making the key first if there is none.
fn ensure_key(path: &Path) -> Result<String> {
    if !path.exists() {
        let public = secrets::generate_key_file(path)?;
        complain!("private key: {} (keep it safe)", path.display());
        return Ok(public);
    }
    let keys = secrets::read_identities(path)?;
    let key = keys.first().context("the key file is empty")?;
    complain!("private key: {} (already there)", path.display());
    Ok(key.to_public().to_string())
}

fn keygen(key_file: Option<PathBuf>) -> Result<()> {
    let path = match key_file {
        Some(path) => path,
        None => default_new_key()?,
    };
    let public = ensure_key(&path)?;
    say!("public key:  {public}");
    Ok(())
}

fn init(name: Option<String>, key_file: Option<PathBuf>) -> Result<()> {
    let name = name
        .or_else(|| std::env::var("SUDO_USER").ok())
        .or_else(|| std::env::var("USER").ok())
        .context("cannot tell your user name; use --name")?;
    let base = match Project::here() {
        Ok(project) => project.base,
        Err(_) => std::env::current_dir()?,
    };
    let path = match key_file {
        Some(path) => path,
        None => secrets::user_key_file().context("no home directory; use --key-file")?,
    };
    let public = ensure_key(&path)?;

    let config_path = base.join(CONFIG_FILE);
    let text = match fs::read_to_string(&config_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", config_path.display())),
    };
    let mut document: toml_edit::DocumentMut = text.parse()?;
    let secrets_table = document
        .entry("secrets")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            toml_edit::Item::Table(table)
        })
        .as_table_mut()
        .context("[secrets] in Caravel.toml is not a table")?;
    let admins = secrets_table
        .entry("admins")
        .or_insert_with(toml_edit::table)
        .as_table_mut()
        .context("[secrets.admins] in Caravel.toml is not a table")?;
    match admins.get(&name).and_then(|v| v.as_str()) {
        Some(existing) if existing == public => say!("{name:?} is already an admin"),
        Some(_) => bail!("{name:?} is already an admin with a different key"),
        None => {
            admins[&name] = toml_edit::value(public);
            secrets::write_atomically(&config_path, document.to_string().as_bytes())?;
            say!(
                "added {name:?} to [secrets.admins] in {}",
                config_path.display()
            );
        }
    }
    Ok(())
}

/// A directory only this user can enter, removed when dropped, preferably in memory.
fn private_dir() -> Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt;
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

/// Run the user's editor on `path`.
fn open_editor(path: &Path) -> Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    // The variable may hold arguments, as in "code --wait".
    let status = Process::new("/bin/sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(path)
        .status()
        .with_context(|| format!("running {editor}"))?;
    if !status.success() {
        bail!("the editor failed, so nothing was changed");
    }
    Ok(())
}

/// An editor that is back this soon without changes has probably not waited.
const TOO_QUICK: Duration = Duration::from_secs(2);

/// Let the user change `scratch`, and return what it then holds.
fn edit_scratch(scratch: &Path, before: &str) -> Result<String> {
    let started = Instant::now();
    open_editor(scratch)?;
    let mut edited = fs::read_to_string(scratch)?;
    if edited == before && started.elapsed() < TOO_QUICK {
        complain!(
            "Your editor returned at once, so it may still be open. Graphical editors \
             need telling to wait, as in EDITOR=\"code --wait\"."
        );
        if std::io::stdin().is_terminal() {
            output::prompt("Save your changes, then press Enter (or just press Enter to stop): ");
            std::io::stdin().read_line(&mut String::new())?;
            edited = fs::read_to_string(scratch)?;
        }
    }
    Ok(edited)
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
    let (shown, originals) = reveal(&project.session(key_file.clone()), &name, &code)?;

    let dir = private_dir()?;
    let scratch = dir.path().join(path.file_name().context("no file name")?);
    fs::write(&scratch, &shown)?;
    let mut edited = edit_scratch(&scratch, &shown)?;
    // Refusing to save must not throw away what was typed.
    while let Err(e) = secrets::markers(&edited) {
        if !std::io::stdin().is_terminal() {
            return Err(e.context(format!("{name} was not saved")));
        }
        complain!("error: {e:#}");
        output::prompt("Not saved. Edit it again? [Y/n] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if matches!(answer.trim(), "n" | "N" | "no") || answer.is_empty() {
            bail!("{name} was not saved");
        }
        open_editor(&scratch)?;
        edited = fs::read_to_string(&scratch)?;
    }
    // Never save what the user did not write, not even the template of a new file. Values
    // that were already waiting to be encrypted are reason enough to save.
    if edited == shown && !before.iter().any(|m| m.kind == Kind::Encrypt) {
        say!("no changes; {name} was not written");
        return Ok(());
    }

    let readers = if secrets::markers(&edited)?.is_empty() {
        None
    } else {
        Some(project.prepare(&name, yes, key_file.as_deref())?)
    };
    let saved = secrets::rewrite(&edited, |marker| {
        Ok(match marker.kind {
            // Pasted from `secrets encrypt`: keep it.
            Kind::Secret => edited[marker.span.clone()].to_string(),
            Kind::Encrypt => {
                let readers = readers.as_ref().context("nobody can read this file")?;
                let value = match originals.get(&marker.value) {
                    Some(unchanged) => unchanged.clone(),
                    None => secrets::encrypt_value(&name, readers, &marker.value)?,
                };
                format!("caravel.secret(\"{value}\")")
            }
        })
    })?;
    secrets::write_atomically(&path, saved.as_bytes())?;
    say!("saved {name}");
    if let Some(readers) = &readers {
        complain!("its secrets can be read by: {}", names(readers));
    }
    Ok(())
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
                Kind::Encrypt => format!(
                    "caravel.secret(\"{}\")",
                    secrets::encrypt_value(name, readers, &marker.value)?
                ),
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
        (None, None) if std::io::stdin().is_terminal() => {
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
        let value = secrets::encrypt_value(&name, &readers, &String::from_utf8(plain)?)?;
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
    use std::os::unix::fs::PermissionsExt;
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
            let folder = out
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let mut temp = tempfile::NamedTempFile::new_in(folder)?;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o600))?;
            temp.write_all(&plain)?;
            temp.persist(&out)
                .with_context(|| format!("writing {}", out.display()))?;
        }
        None => output::data(&plain)?,
    }
    Ok(())
}
