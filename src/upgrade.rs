//! Changing to the version of Caravel that the settings of this host name.
//!
//! The server only has the packages. This host decides which version it wants, and checks the signature of the people who make Caravel.
//! So a server that was taken over can keep a version from a host, and can give it none that is not ours, nor another than it asked for.
//! See `docs/dev/SERVER_SECURITY.md`.

use std::env::consts::ARCH;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::sha256_of;
use caravel_protocol::release::LIMIT;
use caravel_protocol::signed::{
    Kind, MOST_LISTED, Release, SIGNATURE, SUMS, Version, package_name,
};
use serde::{Deserialize, Serialize};

use crate::agent::Pause;
use crate::command;
use crate::config::{self, Config, Server};
use crate::output;
use crate::resource::package::in_turn;
use crate::state::{self, Lock};
use crate::uplink::releases::Releases;

/// The version of this program.
pub const OWN: &str = env!("CARGO_PKG_VERSION");

const SHORT: Option<Duration> = Some(Duration::from_secs(60));
const INSTALLING: Option<Duration> = Some(Duration::from_secs(15 * 60));

/// Why the last try did not work, for `caravel agent status`.
#[derive(Serialize, Deserialize)]
struct Failed {
    version: String,
    error: String,
}

fn note(state: &Path) -> PathBuf {
    state::file(state, "upgrade.json")
}

/// The version in the settings, if it is another one than this.
pub fn wanted(config: &Config) -> Option<&str> {
    config.version.as_deref().filter(|version| *version != OWN)
}

/// Whether the agent should change to another version now.
pub fn is_due(state: &Path, config: &Config) -> bool {
    // If that cannot be read, the run says so.
    wanted(config).is_some() && matches!(Pause::read(state), Ok(None))
}

/// What went wrong with this version, the last time.
pub fn error(state: &Path, version: &str) -> Result<Option<String>> {
    let failed: Option<Failed> = state::read(&note(state))?;
    let failed = failed.filter(|failed| failed.version == version);
    Ok(failed.map(|failed| failed.error))
}

fn remove_if_there(result: std::io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Change to the version in the settings, if this is another.
pub fn run() -> Result<bool> {
    let state = state::dir()?;
    let config = config::read()?;
    let Some(wanted) = wanted(&config) else {
        if config.version.is_none() {
            bail!("set `version` in {}", config::path().display());
        }
        say!("this is version {OWN} already");
        return Ok(true);
    };
    let doing = format!("caravel is changing to version {wanted}");
    let _lock = Lock::take(&state, &doing)?;
    let result = change(&state, config.server.as_ref(), wanted);
    let note = note(&state);
    match &result {
        Ok(()) => remove_if_there(fs::remove_file(&note), &note)?,
        Err(e) => {
            let failed = Failed {
                version: wanted.into(),
                error: output::plain(&format!("{e:#}"), 1000),
            };
            state::write(&note, &failed, 0o644)?;
        }
    }
    result.with_context(|| format!("changing from version {OWN} to {wanted}"))?;
    say!("changed from version {OWN} to {wanted}");
    Ok(true)
}

fn change(state: &Path, server: Option<&Server>, wanted: &str) -> Result<()> {
    let version = Version::for_host(wanted)?;
    let server = server.context(
        "the package comes from a caravel-server, and there is no [server] in the settings",
    )?;
    let program = std::env::current_exe().context("finding caravel itself")?;
    let kind = installed_as(&program)?;
    // Always the same folder, so that what an interrupted try left goes away.
    let folder = state::file(state, "upgrade");
    remove_if_there(fs::remove_dir_all(&folder), &folder)?;
    make(&folder)?;
    let result = change_in(&folder, state, server, &program, kind, version);
    remove_if_there(fs::remove_dir_all(&folder), &folder)?;
    result
}

fn make(folder: &Path) -> Result<()> {
    let made = fs::DirBuilder::new().mode(0o700).create(folder);
    made.with_context(|| format!("creating {}", folder.display()))
}

fn change_in(
    folder: &Path,
    state: &Path,
    server: &Server,
    program: &Path,
    kind: Kind,
    version: Version,
) -> Result<()> {
    let releases = Releases::open(state, server)?;
    let get = |name: &str, most: u64| -> Result<PathBuf> {
        let to = folder.join(name);
        releases.get(version, name, most, &to)?;
        Ok(to)
    };
    let read = |name: &str| -> Result<String> {
        let file = get(name, MOST_LISTED)?;
        fs::read_to_string(file).with_context(|| format!("reading {name}"))
    };
    let release = Release::read(&read(SUMS)?, &read(SIGNATURE)?)?;
    // An old release is signed too.
    if release.version != version {
        bail!("the server sent version {} instead", release.version);
    }
    let name = package_name(version, kind, ARCH)?;
    let wanted = release.sha256(&name)?;
    let package = get(&name, LIMIT)?;
    if sha256_of(&package)? != wanted {
        bail!(
            "{name} from the server is damaged: it has another SHA-256 than the signed list says"
        );
    }
    let inside = folder.join("inside");
    make(&inside)?;
    try_it(&unpack(kind, &package, &inside)?, version)?;
    install(kind, &package)?;
    let now = command::run_ok(Command::new(program).arg("--version"), SHORT)?;
    expect(&now.stdout, version)
}

/// The kind of package that this program is from. One that somebody put here by hand is theirs to replace.
fn installed_as(program: &Path) -> Result<Kind> {
    let mut deb = Command::new("dpkg-query");
    deb.arg("--search").arg(program);
    let mut rpm = Command::new("rpm");
    rpm.args(["--query", "--queryformat", "%{NAME}: ", "--file"]);
    rpm.arg(program);
    for (kind, mut command) in [(Kind::Deb, deb), (Kind::Rpm, rpm)] {
        // It fails if there is no such program.
        let answer = command::run(&mut command, SHORT);
        if answer.is_ok_and(|o| o.status.success() && o.stdout.starts_with("caravel: ")) {
            return Ok(kind);
        }
    }
    bail!(
        "{} is not from a package, and Caravel only replaces what is; install the package of Caravel once, and \
         remove this file",
        program.display()
    )
}

/// Take the new program out of its package, without installing anything.
fn unpack(kind: Kind, package: &Path, to: &Path) -> Result<PathBuf> {
    match kind {
        Kind::Deb => {
            let mut dpkg = Command::new("dpkg-deb");
            command::run_ok(dpkg.arg("--extract").args([package, to]), SHORT)?;
        }
        Kind::Rpm => {
            // With the name of a package, that of RHEL 8 and 9 writes a file beside it, and that of 10 to standard output.
            let archive = to.with_extension("tgz");
            let mut convert = Command::new("sh");
            convert.args(["-c", r#"rpm2archive - <"$1" >"$2""#, "sh"]);
            command::run_ok(convert.args([package, &archive]), SHORT)?;
            let mut tar = Command::new("tar");
            tar.args(["--extract", "--gzip", "--no-same-owner", "--file"]);
            command::run_ok(tar.arg(&archive).arg("--directory").arg(to), SHORT)?;
        }
    }
    Ok(to.join("usr/bin/caravel"))
}

/// Refuse a version that does not work here, while this one is still installed: it must start, and understand the settings.
fn try_it(program: &Path, version: Version) -> Result<()> {
    let mut command = Command::new(program);
    command.args(["agent", "ready"]);
    if let Some(chosen) = config::chosen() {
        command.arg("--config").arg(chosen);
    }
    let output = command::run_ok(&mut command, SHORT);
    let output =
        output.context("the new version does not work on this host, so it was not installed")?;
    expect(&output.stdout, version)
}

/// `caravel agent ready`, which another version runs before it installs this one.
pub fn ready() -> Result<bool> {
    config::read()?;
    output::data(format!("caravel {OWN}\n").as_bytes())?;
    Ok(true)
}

fn expect(said: &str, version: Version) -> Result<()> {
    let said = said.trim();
    if said != format!("caravel {version}") {
        let said = output::plain(said, 100);
        bail!("the new program says that it is {said:?}, and not version {version}");
    }
    Ok(())
}

fn installer(kind: Kind) -> Command {
    match kind {
        Kind::Deb => {
            let mut dpkg = Command::new("dpkg");
            dpkg.env("DEBIAN_FRONTEND", "noninteractive");
            dpkg.arg("--install");
            dpkg
        }
        Kind::Rpm => {
            let mut rpm = Command::new("rpm");
            // An older version is fine, and so is the same one, if an earlier try went wrong halfway.
            rpm.args(["--upgrade", "--oldpackage", "--replacepkgs"]);
            rpm
        }
    }
}

/// Install it, after waiting for another program that installs something, such as the daily upgrade.
fn install(kind: Kind, package: &Path) -> Result<()> {
    let done =
        in_turn(|| command::to_the_end(|| command::run(installer(kind).arg(package), INSTALLING)));
    let done = done.context("installing the package")?;
    if !done.status.success() {
        bail!("installing the package: failed {}", done.failure());
    }
    Ok(())
}
