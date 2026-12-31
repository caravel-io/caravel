//! How a program of ours changes to another version of itself: `caravel` with a package from its server, and `caravel-server` with one that it
//! downloads. Nothing in a package is used before the signature of the release was checked.

use std::env::consts::ARCH;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use caravel_devkit::command::{self, Output};

use crate::download::sha256_of;
use crate::output;
use crate::release::LIMIT;
use crate::signed::{Kind, MOST_LISTED, Release, SIGNATURE, SUMS, Version, package_name};

const SHORT: Option<Duration> = Some(Duration::from_secs(60));
const INSTALLING: Option<Duration> = Some(Duration::from_secs(15 * 60));
/// How long to wait for another program that installs packages.
const LOCKED: Duration = Duration::from_secs(120);

/// A program that is to be replaced.
pub struct Program<'a> {
    /// Of its package too.
    pub name: &'a str,
    pub path: &'a Path,
    /// The arguments with which a new version says whether it works here. It prints what `--version` prints.
    pub ready: Vec<OsString>,
}

/// Make a folder that only this user can open.
pub fn private_folder(folder: &Path) -> Result<()> {
    let made = fs::DirBuilder::new().mode(0o700).create(folder);
    made.with_context(|| format!("creating {}", folder.display()))
}

/// Read the signed list of a release. `get` downloads a file with this name, of at most this size, to a path.
pub fn read_release(
    folder: &Path,
    get: impl Fn(&str, u64, &Path) -> Result<()>,
) -> Result<Release> {
    let read = |name: &str| -> Result<String> {
        let file = folder.join(name);
        get(name, MOST_LISTED, &file)?;
        fs::read_to_string(file).with_context(|| format!("reading {name}"))
    };
    Release::read(&read(SUMS)?, &read(SIGNATURE)?)
}

impl Program<'_> {
    /// The kind of package that this program is from. One that somebody put here by hand is theirs to replace.
    pub fn kind(&self) -> Result<Kind> {
        let mut deb = Command::new("dpkg-query");
        deb.arg("--search").arg(self.path);
        let mut rpm = Command::new("rpm");
        rpm.args(["--query", "--queryformat", "%{NAME}: ", "--file"]);
        rpm.arg(self.path);
        let owner = format!("{}: ", self.name);
        for (kind, mut command) in [(Kind::Deb, deb), (Kind::Rpm, rpm)] {
            // It fails if there is no such program.
            let answer = command::run(&mut command, SHORT);
            if answer.is_ok_and(|o| o.status.success() && o.stdout.starts_with(&owner)) {
                return Ok(kind);
            }
        }
        bail!(
            "{} is not from a package, and Caravel only replaces what is; install the package of {} once, and \
             remove this file",
            self.path.display(),
            self.name
        )
    }

    /// Install the version of a release whose signature was checked, if it works here.
    pub fn change_to(
        &self,
        release: &Release,
        kind: Kind,
        folder: &Path,
        get: impl Fn(&str, u64, &Path) -> Result<()>,
    ) -> Result<()> {
        let name = package_name(self.name, release.version, kind, ARCH)?;
        let wanted = release.sha256(&name)?;
        let package = folder.join(&name);
        get(&name, LIMIT, &package)?;
        if sha256_of(&package)? != wanted {
            bail!("{name} is damaged: it has another SHA-256 than the signed list says");
        }
        let inside = folder.join("inside");
        private_folder(&inside)?;
        let new = unpack(kind, &package, &inside)?.join(self.name);
        // It must start, and understand the settings, while this one is still installed.
        let said = command::run_ok(Command::new(new).args(&self.ready), SHORT);
        let said = said.context("the new version does not work here, so it was not installed")?;
        self.expect(&said.stdout, release.version)?;
        install(kind, &package)?;
        let now = command::run_ok(Command::new(self.path).arg("--version"), SHORT)?;
        self.expect(&now.stdout, release.version)
    }

    fn expect(&self, said: &str, version: Version) -> Result<()> {
        let said = said.trim();
        if said != format!("{} {version}", self.name) {
            let said = output::plain(said, 100);
            bail!("the new program says that it is {said:?}, and not version {version}");
        }
        Ok(())
    }
}

/// Take what is in a package out of it, without installing anything. Returns the folder with the programs.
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
    Ok(to.join("usr/bin"))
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

/// Do this again and again while another program has the lock of the packages.
pub fn in_turn(mut run: impl FnMut() -> Result<Output>) -> Result<Output> {
    let start = Instant::now();
    loop {
        let out = run()?;
        // What apt, dpkg and rpm say, in this order.
        let locked = [
            "Could not get lock",
            "lock was locked by",
            "can't create transaction lock",
        ];
        let locked = locked.iter().any(|text| out.stderr.contains(text));
        if out.status.success() || !locked || start.elapsed() > LOCKED {
            return Ok(out);
        }
        command::pause(Duration::from_secs(1))?;
    }
}
