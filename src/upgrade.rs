//! Changing to another version of Caravel, which the server of this host has.
//!
//! The server only has the packages. This host checks the signature of the people who make Caravel, whoever asks for the upgrade, and only
//! goes back to an older version if somebody names it.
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
use nix::unistd::Uid;

use crate::command;
use crate::config;
use crate::output;
use crate::resource::package::in_turn;
use crate::state::{self, Lock};
use crate::uplink::releases::Releases;

/// The version of this program.
pub const OWN: &str = env!("CARGO_PKG_VERSION");

const SHORT: Option<Duration> = Some(Duration::from_secs(60));
const INSTALLING: Option<Duration> = Some(Duration::from_secs(15 * 60));

fn remove_if_there(result: std::io::Result<()>, path: &Path) -> Result<()> {
    match result {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Change to this version, or to the newest that the server has. Only a version that somebody names can be older than this one.
pub fn run(wanted: Option<&str>) -> Result<bool> {
    let state = state::dir()?;
    let server = config::read()?.server.context(
        "the package comes from a caravel-server, and there is no [server] in the settings",
    )?;
    let named = wanted.map(Version::for_host).transpose()?;
    if named.is_some_and(|version| version.to_string() == OWN) {
        say!("this is version {OWN} already");
        return Ok(true);
    }
    // Without root it would only fail once everything is there.
    if !Uid::effective().is_root() {
        bail!("this needs root; use sudo");
    }
    let _lock = Lock::take(&state, "caravel is changing to another version")?;
    // Always the same folder, so that what an interrupted try left goes away.
    let folder = state::file(&state, "upgrade");
    remove_if_there(fs::remove_dir_all(&folder), &folder)?;
    make(&folder)?;
    let result = change(&folder, &Releases::open(&state, &server)?, named);
    remove_if_there(fs::remove_dir_all(&folder), &folder)?;
    match result.with_context(|| format!("this is still version {OWN}"))? {
        Some(version) => say!("changed from version {OWN} to {version}"),
        None => say!("this is version {OWN} already, and the server has no newer one"),
    }
    Ok(true)
}

/// Returns the new version, if there is one.
fn change(folder: &Path, releases: &Releases, named: Option<Version>) -> Result<Option<Version>> {
    let program = std::env::current_exe().context("finding caravel itself")?;
    let kind = installed_as(&program)?;
    let version = match named {
        Some(version) => version,
        None => {
            let newest = releases.newest(&folder.join("newest"))?;
            if newest <= Version::parse(OWN)? {
                return Ok(None);
            }
            newest
        }
    };
    change_to(folder, releases, &program, kind, version)?;
    Ok(Some(version))
}

fn make(folder: &Path) -> Result<()> {
    let made = fs::DirBuilder::new().mode(0o700).create(folder);
    made.with_context(|| format!("creating {}", folder.display()))
}

fn change_to(
    folder: &Path,
    releases: &Releases,
    program: &Path,
    kind: Kind,
    version: Version,
) -> Result<()> {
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
