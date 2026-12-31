//! `caravel-server releases`: the versions of Caravel that hosts can get here.
//!
//! The server only takes what the people who make Caravel have signed, and passes on the signature, as hosts check it again. So it does
//! not matter where a package comes from, nor who has had it since.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::address::without_password;
use caravel_protocol::download::{TIMEOUT, check_address, download, sha256_of};
use caravel_protocol::module::Stored;
use caravel_protocol::output::{self, plain};
use caravel_protocol::release::LIMIT;
use caravel_protocol::say;
use caravel_protocol::signed::{MOST_LISTED, Release, SIGNATURE, SUMS, Version};
use clap::Subcommand;

use crate::cli::{Format, table};
use crate::db::{By, Db, NewRelease, Outcome, PackageFile};
use crate::modules::store::Store;
use crate::settings::Settings;
use crate::text::{ago, bytes, json};

/// Where releases are published.
const PUBLISHED: &str = "https://github.com/caravel-io/caravel/releases";
/// The files of the newest one.
pub const LATEST: &str = "https://github.com/caravel-io/caravel/releases/latest/download";

#[derive(Subcommand)]
pub enum Releases {
    /// Get a version of Caravel from GitHub: the newest, unless another is named
    Sync {
        /// The version, such as 0.5.0
        version: Option<String>,
        /// Address of a folder with the files of the release, such as a mirror of your own. The signature shows whether they are right,
        /// so it can be an http:// address
        #[arg(long, value_name = "ADDRESS", conflicts_with = "version")]
        from: Option<String>,
    },
    /// Add a version from files on this machine, for a server without internet access. The user of the server must be able to read them
    Add {
        /// The files of the release: SHA256SUMS, SHA256SUMS.minisig, and the packages of Caravel that hosts need
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
    },
    /// Remove a version. Hosts that have it keep it
    Remove {
        /// The version, such as 0.5.0
        version: String,
    },
}

pub fn run(
    db: &Db,
    by: &By,
    settings: &Settings,
    command: Option<Releases>,
    format: Format,
) -> Result<()> {
    let store = &Store::new(settings);
    match command {
        None => list(db, format),
        Some(Releases::Add { files }) => add(db, by, store, &files),
        Some(Releases::Sync { version, from }) => {
            let base = match (&version, from) {
                (Some(version), _) => format!("{PUBLISHED}/download/v{}", Version::parse(version)?),
                (None, Some(from)) => {
                    // What it is signed with vouches for all of it, and not the connection.
                    check_address(&from, Some("signed")).context("--from")?;
                    from.trim_end_matches('/').to_string()
                }
                (None, None) => LATEST.into(),
            };
            sync(db, by, store, &base)
        }
        Some(Releases::Remove { version }) => {
            let version = Version::parse(&version)?;
            if !store.remove_release(db, by, version)? {
                bail!("the server has no version {version} of Caravel");
            }
            say!("removed {version}");
            Ok(())
        }
    }
}

fn list(db: &Db, format: Format) -> Result<()> {
    let releases = db.releases()?;
    if format == Format::Json {
        return json(&releases);
    }
    if releases.is_empty() {
        say!(
            "there are no versions of Caravel for hosts here; `caravel-server releases sync` gets the newest"
        );
        return Ok(());
    }
    let mut rows = vec![["VERSION", "ADDED", "BY", "SIZE", "PACKAGES"].map(String::from)];
    for release in &releases {
        let names: Vec<&str> = release.packages.iter().map(|p| p.name.as_str()).collect();
        rows.push([
            release.version.clone(),
            ago(release.added_at),
            plain(&release.added_by, 30),
            bytes(release.packages.iter().map(|p| p.file.size).sum()),
            names.join(", "),
        ]);
    }
    table(&rows);
    Ok(())
}

/// Read a small file, and no more of it than there may be.
fn read(path: &Path) -> Result<String> {
    let context = || {
        format!(
            "reading {} as the user of the server, who must be able to",
            path.display()
        )
    };
    let mut text = String::new();
    let size = File::open(path)
        .and_then(|file| file.take(MOST_LISTED + 1).read_to_string(&mut text))
        .with_context(context)?;
    if size as u64 > MOST_LISTED {
        bail!("{} is too large", path.display());
    }
    Ok(text)
}

fn add(db: &Db, by: &By, store: &Store, files: &[PathBuf]) -> Result<()> {
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let find = |wanted: &str| {
        let found = files.iter().find(|file| name(file) == wanted);
        found.with_context(|| format!("{wanted} of the release is needed too"))
    };
    let (sums, signature) = (read(find(SUMS)?)?, read(find(SIGNATURE)?)?);
    let release = Release::read(&sums, &signature)?;
    let ours = release.packages();
    let mut packages = vec![];
    for file in files
        .iter()
        .filter(|file| ![SUMS, SIGNATURE].contains(&name(file).as_str()))
    {
        if !ours.contains(&name(file)) {
            bail!(
                "{} is no package of Caravel {} for hosts",
                file.display(),
                release.version
            );
        }
        packages.push((name(file), file.clone()));
    }
    if packages.is_empty() {
        bail!(
            "there is no package among these files; the release has {}",
            ours.join(", ")
        );
    }
    keep(db, by, store, &release, (&sums, &signature), packages)
}

pub fn sync(db: &Db, by: &By, store: &Store, base: &str) -> Result<()> {
    // Before anything is downloaded.
    store.open(db)?;
    let folder = tempfile::TempDir::new().context("making a temporary folder")?;
    // Each in a folder of its own, as `download` measures that.
    let get = |name: &str, limit: u64| -> Result<PathBuf> {
        let folder = folder.path().join(name);
        fs::create_dir(&folder)?;
        let file = folder.join(name);
        download(&format!("{base}/{name}"), &file, Some(limit), TIMEOUT)?;
        Ok(file)
    };
    let (sums, signature) = (
        read(&get(SUMS, MOST_LISTED)?)?,
        read(&get(SIGNATURE, MOST_LISTED)?)?,
    );
    let release = Release::read(&sums, &signature).with_context(|| without_password(base, base))?;
    let version = release.version;
    let names = release.packages();
    let there = db
        .releases()?
        .into_iter()
        .find(|kept| kept.version == version.to_string());
    let is_there = |name: &String| {
        there
            .iter()
            .flat_map(|kept| &kept.packages)
            .any(|p| p.name == *name)
    };
    if !names.is_empty() && names.iter().all(is_there) {
        say!("unchanged: {version}");
        return Ok(());
    }
    let mut packages = vec![];
    for name in names {
        // One package may be the most that this disk has room for.
        packages.push((name.clone(), get(&name, LIMIT)?));
    }
    if packages.is_empty() {
        bail!("version {version} has no packages for hosts");
    }
    keep(db, by, store, &release, (&sums, &signature), packages)
}

/// Compare the packages with the signed list, and keep them.
fn keep(
    db: &Db,
    by: &By,
    store: &Store,
    release: &Release,
    (sums, signature): (&str, &str),
    from: Vec<(String, PathBuf)>,
) -> Result<()> {
    let mut packages = vec![];
    let mut content: Box<dyn Read> = Box::new(std::io::empty());
    for (name, path) in from {
        let wanted = release.sha256(&name)?;
        let context = || {
            format!(
                "reading {} as the user of the server, who must be able to",
                path.display()
            )
        };
        let size = fs::metadata(&path).with_context(context)?.len();
        if size > LIMIT {
            bail!("{name} is too large");
        }
        if sha256_of(&path).with_context(context)? != wanted {
            bail!(
                "{name} is damaged, or not that of this release: it has another SHA-256 than the signed list says"
            );
        }
        // What is stored is compared once more, as the file could change in between.
        content = Box::new(content.chain(File::open(&path).with_context(context)?));
        packages.push(PackageFile {
            name,
            file: Stored {
                sha256: wanted.into(),
                size,
            },
        });
    }
    let version = release.version;
    let new = NewRelease {
        version,
        sums,
        signature,
        packages: &packages,
    };
    match store.add_release(db, by, &new, &mut content)? {
        Outcome::New => say!("added {version}"),
        Outcome::Same => say!("unchanged: {version}"),
        Outcome::No(_, why) => bail!(why),
    }
    for package in &packages {
        output::data(format!("  {}, {}\n", package.name, bytes(package.file.size)).as_bytes())?;
    }
    Ok(())
}
