//! `caravel-server modules`.

use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::module::{CONFIG_FILE, check_name, check_tag, release_numbers};
use caravel_protocol::output::{self, plain};
use caravel_protocol::package;
use caravel_protocol::time::with_date;
use caravel_protocol::{complain, say};
use clap::Subcommand;

use super::store::Store;
use super::sync::{Sync, about, check_address, describe};
use crate::cli::{Format, table};
use crate::db::{By, Db, Followed, Kept, Outcome};
use crate::settings::Settings;
use crate::text::bytes;
use crate::text::{ago, json};

#[derive(Subcommand)]
pub enum Modules {
    /// Show the versions of a module, with the SHA-256 of each file
    Show {
        /// Name of the module
        name: String,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Add a version from a folder on this machine, such as a clone of its repository. The user of the
    /// server must be able to read it. For a module in Rust, run `caravel module build --release` in it
    /// first, on a computer with Rust
    Add {
        /// Folder of the module, with its Caravel.toml
        folder: PathBuf,
        /// What to call this version, such as v1.2.0
        #[arg(long)]
        tag: String,
    },
    /// Remove a version. Hosts that have it already keep using it. Asks first
    Remove {
        /// Name of the module
        name: String,
        /// The version
        tag: String,
        /// Do not ask
        #[arg(long, short)]
        yes: bool,
    },
    /// Follow a public repository, so that `modules sync` gets its releases
    Follow {
        /// What the module calls itself, in [module] of its Caravel.toml
        name: String,
        /// The https:// address of its repository
        git: String,
    },
    /// No longer follow a repository. The versions that are here stay
    Unfollow {
        /// Name of the module
        name: String,
    },
    /// Get new releases of the modules that are followed: the newest at first, and from then on all that
    /// are newer. A release is a tag such as v1.2.0
    Sync {
        /// Only this module
        name: Option<String>,
        /// Get this version of it, whether or not it is newer
        #[arg(long, requires = "name")]
        tag: Option<String>,
    },
    /// Compare every file with its SHA-256
    Verify,
    /// Make the folder for modules ready, after changing `folder` in [modules]. If it is a mount, it must be
    /// mounted
    Init,
}

pub fn run(
    db: &Db,
    by: &By,
    settings: &Settings,
    command: Option<Modules>,
    format: Format,
) -> Result<()> {
    let store = &Store::new(settings);
    let Some(command) = command else {
        return list(db, store, format);
    };
    match command {
        Modules::Show { name, output } => show(db, &name, output),
        Modules::Add { folder, tag } => add(db, by, store, folder, &tag),
        Modules::Remove { name, tag, yes } => {
            check_name(&name)?;
            check_tag(&tag)?;
            let kept = db.module(&name, &tag)?.filter(|k| k.removed_at.is_none());
            let kept = kept.with_context(|| format!("there is no {name} {tag}"))?;
            if !yes {
                confirm(&kept)?;
            }
            if !store.remove(db, by, &name, &tag)? {
                bail!("{name} {tag} is gone already");
            }
            say!("removed {name} {tag}");
            Ok(())
        }
        Modules::Follow { name, git } => {
            check_name(&name)?;
            check_address(&git)?;
            match db.follow(by, &name, &git)? {
                Some(before) if before != git => {
                    say!("following {name} at {git}, instead of {before}")
                }
                _ => say!("following {name} at {git}"),
            }
            Ok(())
        }
        Modules::Unfollow { name } => {
            check_name(&name)?;
            if !db.unfollow(by, &name)? {
                bail!("{name} is not followed");
            }
            say!("no longer following {name}");
            Ok(())
        }
        Modules::Sync { name, tag } => {
            let mut followed = db.followed()?;
            if let Some(name) = &name {
                check_name(name)?;
                followed.retain(|one| one.name == *name);
                if followed.is_empty() {
                    bail!("{name} is not followed");
                }
            }
            tag.as_deref().map(check_tag).transpose()?;
            if followed.is_empty() {
                say!("no modules are followed");
            }
            // Before anything is downloaded.
            store.open(db)?;
            match (Sync { db, store, by }).all(&followed, tag.as_deref())? {
                true => Ok(()),
                false => bail!("not all modules could be brought up to date"),
            }
        }
        Modules::Verify => {
            let wrong = store.verify(db)?;
            if wrong.is_empty() {
                say!("all files are as they should be");
                return Ok(());
            }
            wrong
                .iter()
                .for_each(|wrong| complain!("{} {wrong}", output::error()));
            bail!("publish these versions again, from the same files, after removing them")
        }
        Modules::Init => {
            store.prepare(db)?;
            say!("{} is ready for modules", store.path().display());
            Ok(())
        }
    }
}

fn list(db: &Db, store: &Store, format: Format) -> Result<()> {
    let (modules, followed) = (db.modules(None)?, db.followed()?);
    let there: Vec<&Kept> = modules.iter().filter(|k| k.removed_at.is_none()).collect();
    let used = db.space_of_modules()?;
    if format == Format::Json {
        return json(&serde_json::json!({
            "versions": there, "followed": followed, "size": used, "limit": store.most,
        }));
    }
    let mut rows = vec![["NAME", "NEWEST", "VERSIONS", "PUBLISHED", "FOLLOWS"].map(String::from)];
    let mut names: Vec<&str> = there.iter().map(|k| k.module.name.as_str()).collect();
    names.extend(followed.iter().map(|f| f.name.as_str()));
    names.sort_unstable();
    names.dedup();
    for name in names {
        let versions: Vec<_> = there.iter().filter(|k| k.module.name == name).collect();
        let count = versions.len();
        // Without a release, the one that was published last.
        let released = versions
            .iter()
            .filter(|k| release_numbers(&k.module.tag).is_some());
        let newest = released
            .max_by_key(|k| release_numbers(&k.module.tag))
            .or(versions.first());
        let git = followed.iter().find(|f| f.name == name);
        rows.push([
            name.into(),
            newest.map_or("-".into(), |k| k.module.tag.clone()),
            count.to_string(),
            newest.map_or("-".into(), |k| ago(k.published_at)),
            git.map_or("-".into(), |f| plain(&f.git, 200)),
        ]);
    }
    match rows.len() {
        1 => say!("there are no modules"),
        _ => {
            table(&rows);
            say!("{} of {} used", bytes(used), bytes(store.most));
        }
    }
    for Followed { name, error, .. } in &followed {
        if let Some(error) = error {
            complain!(
                "{} {name} could not be brought up to date: {error}",
                output::warning()
            );
        }
    }
    // Last, as a dead mount never answers.
    if let Err(e) = store.open(db) {
        complain!("{} {e:#}", output::warning());
    }
    Ok(())
}

fn show(db: &Db, name: &str, format: Format) -> Result<()> {
    check_name(name)?;
    let versions = db.modules(Some(name))?;
    if versions.is_empty() {
        bail!("there is no module {name}");
    }
    if format == Format::Json {
        return json(&versions);
    }
    for kept in &versions {
        let module = &kept.module;
        if let Some(at) = kept.removed_at {
            say!("{module}, removed {}", with_date(at));
            continue;
        }
        let by = plain(&kept.published_by, 64);
        say!(
            "{module}, published {} by {by}",
            with_date(kept.published_at)
        );
        if let Some(source) = &kept.source {
            say!(
                "  from {}, commit {}",
                plain(&source.git, 200),
                source.commit
            );
        }
        match kept.fetched_at {
            Some(at) => say!("  last downloaded {}", ago(at)),
            None => say!("  never downloaded"),
        }
        for (system, file) in module.files() {
            let what = system.unwrap_or("code");
            say!("  {}  {what}, {}", file.sha256, bytes(file.size));
        }
    }
    Ok(())
}

fn add(db: &Db, by: &By, store: &Store, folder: PathBuf, tag: &str) -> Result<()> {
    let shown = folder.display();
    let context = || format!("reading {shown} as the user of the server, who must be able to");
    let folder = folder.canonicalize().with_context(context)?;
    let settings = folder.join(CONFIG_FILE);
    if !settings.is_file() {
        bail!("{shown} has no {CONFIG_FILE}, so it is no module");
    }
    let text = fs::read(settings).with_context(context)?;
    let (name, _) = about(&[(CONFIG_FILE.into(), text)]).with_context(|| shown.to_string())?;
    let version = package::version(&name, tag, &folder)?;
    let mut from: Box<dyn Read> = Box::new(Cursor::new(version.code));
    for path in version.artifacts.values() {
        from = Box::new(from.chain(File::open(path)?));
    }
    let module = &version.module;
    match store.add(db, by, module, None, &mut from)? {
        Outcome::New => say!("added {module} ({})", describe(module)),
        Outcome::Same => say!("unchanged: {module}"),
        Outcome::No(_, why) => bail!(why),
    }
    for (system, file) in module.files() {
        say!("  {}  {}", file.sha256, system.unwrap_or("code"));
    }
    Ok(())
}

fn confirm(kept: &Kept) -> Result<()> {
    let module = &kept.module;
    if !output::can_ask() {
        bail!("this removes {module}; use --yes if nobody is there to answer");
    }
    match kept.fetched_at {
        Some(at) => say!("{module} was last downloaded {}", ago(at)),
        None => say!("nobody has downloaded {module}"),
    }
    say!(
        "Hosts that have it keep using it. Hosts that need it and do not have it, such as new ones, fail from now on,"
    );
    say!(
        "until the project that they run uses another version. The tag cannot be used for other files."
    );
    if !output::agrees(&format!("Remove {module}? [y/N] "), false)? {
        bail!("nothing was removed");
    }
    Ok(())
}
