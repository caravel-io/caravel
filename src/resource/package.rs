use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::{has_apt, on_path};
use caravel_protocol::messages::PackageInfo;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::common::{OneOrMore, sha256_hex};
use super::{Context, Resource};
use crate::command::{self, Output};
use crate::report::Change;
use crate::state;

mod source;
use source::Fetched;

/// Long enough for a large install over a slow link.
const TIMEOUT: Option<Duration> = Some(Duration::from_secs(1800));

/// How long `ensure = "latest"` uses an index again, so that an agent does not contact the
/// mirrors on every run.
const MAX_AGE: Duration = Duration::from_secs(3600);

/// How long to wait for another apt or dnf.
const LOCKED: Duration = Duration::from_secs(120);

/// Where apt keeps which packages only came along with others.
const APT_MARKS: &str = "/var/lib/apt/extended_states";
/// Changes with everything that dnf does.
const DNF_HISTORY: &str = "/var/lib/dnf/history.sqlite";

/// The last time this run refreshed the index: when, and what went wrong.
type Refreshed = (SystemTime, Option<String>);

thread_local! {
    static REFRESHED: RefCell<Option<Refreshed>> = const { RefCell::new(None) };
}

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
    Latest,
}

/// Packages managed with apt or dnf, from their repositories or from a file.
///
/// Names must be real packages; installing a virtual name is an error that lists the providers.
/// Groups, such as `@core`, and wildcards are not accepted. Installing can remove packages
/// that conflict, as the native tool decides, and removing a package removes those that need
/// it. What it brought along and nothing needs any more stays, until you run
/// `apt autoremove` or `dnf autoremove`. These never take a package that you declare: if something else
/// brought it along, Caravel marks it as wanted, as `apt-mark manual` and `dnf mark install` do. Removing with apt leaves configuration files
/// behind. An update keeps configuration files that were changed, and puts the new one
/// beside them, as `.dpkg-dist` or `.rpmnew`.
///
/// A package that would change but is held, with `apt-mark hold` or `dnf versionlock`, is an
/// error. While another apt or dnf works, Caravel waits up to two minutes. If dpkg was interrupted, such as by a
/// power cut, Caravel first has it finish, with `dpkg --configure -a`, and warns of that.
///
/// Before it installs something, Caravel refreshes the package index, the list of packages
/// that the repositories have. It does so once per run, and again if apt's list of
/// repositories changed since. When everything is installed, the mirrors are not contacted.
/// `"latest"` needs a recent index on every run, so it refreshes one that Caravel last
/// refreshed more than an hour ago. If refreshing fails, Caravel prints a warning and goes on
/// with the index it has.
///
/// Check mode does not refresh the index. A name or version that is not in it is an error,
/// unless there is no index yet or an earlier step may add the package. A package of a dnf
/// module that is not enabled, or one that is excluded, counts as not there.
///
/// With a `source`, the package comes from a `.deb` or `.rpm` file: a path on this machine, a file of the project, or an address. It is
/// installed if it is not there, or has another version than the one that the file says, which can be a downgrade. The name of the
/// file does not matter. What the package needs comes from the repositories. A file with the same version but other content
/// changes nothing. If a repository has a newer version, a system upgrade can install that, and Caravel then goes back to
/// the file. A file that holds another package than `name`, or one for another processor, is an error.
///
/// **Whoever can change the file, or what the address sends, has control of this machine**, as a package runs scripts as root. apt does not
/// look at the signature of a file, and neither does dnf unless `localpkg_gpgcheck` is set in `/etc/dnf/dnf.conf`. So keep files where only root
/// can write, and set `sha256` for an address. Caravel installs a private copy, which nobody can change between the check and the installation.
///
/// Check mode does not download, so if another version is installed than the one that came from the address, it says
/// `(unknown)` for the new one. It does not look at what else the package needs. It reads a file as it is now, also if an
/// earlier step would replace it. A file that is not there yet is an error, unless an
/// earlier step would change something and may supply it.
///
/// ```lua
/// caravel.core.Package{
///   name = { "curl", "jq" },
/// }
/// ```
///
/// ```lua
/// caravel.core.Package{
///   name   = "myapp",
///   source = "/opt/packages/myapp_1.2.0_amd64.deb",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Package {
    /// The package, or a list of several, which one run of apt or dnf installs or removes together.
    pub name: OneOrMore,
    /// Defaults to `"present"`: installed, at any version. `"latest"` also upgrades it
    /// whenever a newer version is available.
    #[serde(default)]
    pub ensure: Ensure,
    /// Exact version, or a prefix such as `"1.26.*"`, of which the newest is installed. Needs
    /// a single package. May downgrade. The release is part of a version, as in `"1.26.3-1.el9"`,
    /// so write `"1.26.3-*"` for any. The epoch, as in `"2:1.26.3-1"`, may be left out. End a
    /// prefix with a dot or a dash, as `"1.2*"` also fits 1.20.
    pub version: Option<String>,
    /// File to install the package from, such as `"/opt/packages/myapp.rpm"`. A relative path is a file of the project. It can also be
    /// an `https://` address, or an `http://` one with `sha256`. Needs a single package, and not `version` or
    /// `"latest"`. With `"absent"`, it is not used.
    pub source: Option<PathBuf>,
    /// SHA-256 of the file at the address in `source`. Anything else is refused. For a new version, change it along with
    /// `source`. Without it, Caravel trusts what the server sends, and downloads again only when `source` changes or another version is
    /// installed. So an address that always has the latest version is downloaded once.
    pub sha256: Option<String>,
    /// Whether to refresh the package index before installing something, and for `"latest"`.
    /// Defaults to `true`. With `false`, something else must keep the index current, though
    /// dnf still refreshes one that is too old by its own settings.
    #[serde(default = "yes")]
    pub refresh: bool,
    /// What `check` found at the `source`, for `apply`.
    #[serde(skip)]
    fetched: RefCell<Option<Fetched>>,
}

fn yes() -> bool {
    true
}

/// What a `Package` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct PackageHandle {
    /// The package, or the list of them, as declared.
    name: OneOrMore,
    /// `"present"` if all are installed, otherwise `"absent"`.
    ensure: String,
    /// Installed version, when `name` is a single package. The newest, if there are several.
    version: Option<String>,
    /// Installed versions by package, when `name` is a list.
    versions: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Copy)]
pub(super) enum Provider {
    Apt,
    Dnf,
}

enum Installed {
    No,
    /// Unpacked or configured only partly.
    Broken,
    /// Every installed version, as dnf keeps several of some packages, such as the kernel. The last
    /// is the one that was installed last.
    Yes(Vec<String>),
}

fn prepare(program: &str, args: &[&str]) -> Command {
    let mut command = command::detached(program);
    command
        .args(args)
        .env("DEBIAN_FRONTEND", "noninteractive")
        .env("LC_ALL", "C");
    command
}

fn run(program: &str, args: &[&str]) -> Result<Output> {
    command::run(&mut prepare(program, args), TIMEOUT)
}

pub(super) fn run_ok(program: &str, args: &[&str]) -> Result<Output> {
    command::run_ok(&mut prepare(program, args), TIMEOUT)
}

/// Run apt or dnf, waiting while another one works, such as the daily upgrade. Both fail at once for
/// some of their locks.
pub(super) fn run_in_turn(program: &str, args: &[&str]) -> Result<Output> {
    in_turn(|| run(program, args))
}

/// Do this again and again while another program has the lock of the packages.
pub(crate) fn in_turn(mut run: impl FnMut() -> Result<Output>) -> Result<Output> {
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

fn dnf(args: &[&str]) -> Result<()> {
    let mut all = vec!["-y", "-q"];
    all.extend_from_slice(args);
    succeeded("dnf", &all, &run_in_turn("dnf", &all)?)
}

fn succeeded(program: &str, args: &[&str], out: &Output) -> Result<()> {
    if !out.status.success() {
        bail!("{program} {} failed {}", args.join(" "), out.failure());
    }
    Ok(())
}

/// Without this option `apt-get update` succeeds when a repository is unreachable.
pub(super) const STRICT: &str = "APT::Update::Error-Mode=any";

pub(super) fn apt_get(args: &[&str]) -> Result<()> {
    let mut all = vec![
        "-y",
        "-q",
        "-o",
        "Dpkg::Options::=--force-confold",
        "-o",
        "DPkg::Lock::Timeout=120",
        // Without a terminal for dpkg there is no progress bar in an error, and a script that asks
        // something on the terminal fails at once.
        "-o",
        "Dpkg::Use-Pty=0",
    ];
    all.extend_from_slice(args);
    let mut out = run_in_turn("apt-get", &all)?;
    if out.stderr.contains("dpkg was interrupted") {
        let finish = ["--force-confold", "--configure", "-a"];
        succeeded("dpkg", &finish, &run_in_turn("dpkg", &finish)?)?;
        complain!(
            "{} dpkg was interrupted earlier, and has now finished what it was doing",
            crate::output::warning()
        );
        out = run_in_turn("apt-get", &all)?;
    }
    succeeded("apt-get", &all, &out)
}

/// Whether `installed` satisfies the pin. The epoch ("2:") may be left out, and one of 0 is the same as
/// none.
fn version_matches(pin: &str, installed: &str) -> bool {
    let pin = pin.strip_prefix("0:").unwrap_or(pin);
    let matches = |version: &str| match pin.strip_suffix('*') {
        Some(prefix) => version.starts_with(prefix),
        None => version == pin,
    };
    matches(installed) || installed.split_once(':').is_some_and(|(_, v)| matches(v))
}

/// The value of an `apt-cache policy` field in the block for exactly `name`.
fn policy_field(policy: &str, name: &str, field: &str) -> Option<String> {
    let base = name.split(':').next().unwrap_or(name);
    let mut lines = policy.lines();
    lines.find(|l| *l == format!("{name}:") || *l == format!("{base}:"))?;
    lines
        .take_while(|l| l.starts_with(' '))
        .find_map(|l| l.trim().strip_prefix(field).map(|v| v.trim().to_string()))
}

/// Every package that is installed, for the server. `None` if this system has no dpkg or rpm.
pub fn all_installed() -> Result<Option<Vec<PackageInfo>>> {
    let Ok(provider) = Provider::detect() else {
        return Ok(None);
    };
    let text = match provider {
        Provider::Apt => {
            let format = "-f=${db:Status-Status}\t${Package}\t${Version}\t${Architecture}\n";
            run_ok("dpkg-query", &["-W", format])?.stdout
        }
        Provider::Dnf => {
            let epoch = "%|EPOCH?{%{EPOCH}:}|";
            let format =
                format!("installed\\t%{{NAME}}\\t{epoch}%{{VERSION}}-%{{RELEASE}}\\t%{{ARCH}}\\n");
            run_ok("rpm", &["-qa", "--qf", &format])?.stdout
        }
    };
    Ok(Some(listed(&text)))
}

/// Read the lines of [`all_installed`].
fn listed(text: &str) -> Vec<PackageInfo> {
    let line = |line: &str| {
        let mut fields = line.split('\t').map(String::from);
        let (status, name) = (fields.next()?, fields.next()?);
        // rpm lists the keys that it trusts as packages.
        let fits = ["installed", "triggers-pending", "triggers-awaited"].contains(&&*status)
            && name != "gpg-pubkey";
        let (version, arch) = (fields.next()?, fields.next()?);
        fits.then_some(PackageInfo {
            name,
            version,
            arch,
        })
    };
    let mut all: Vec<PackageInfo> = text.lines().filter_map(line).collect();
    all.sort();
    all
}

impl Provider {
    pub(super) fn detect() -> Result<Self> {
        if has_apt() {
            Ok(Self::Apt)
        } else if on_path("dnf") {
            Ok(Self::Dnf)
        } else {
            bail!("no supported package manager found (apt-get or dnf)")
        }
    }

    fn installed(self, name: &str) -> Result<Installed> {
        match self {
            Self::Apt => {
                let out = run(
                    "dpkg-query",
                    &["-W", "-f=${db:Status-Status}|${Version}\n", name],
                )?;
                // 1 is for a package that it does not know.
                if !matches!(out.status.code(), Some(0 | 1)) {
                    bail!("dpkg-query failed {}", out.failure());
                }
                let mut broken = false;
                for line in out.stdout.lines() {
                    let Some((status, version)) = line.split_once('|') else {
                        continue;
                    };
                    match status {
                        "installed" | "triggers-pending" | "triggers-awaited" => {
                            return Ok(Installed::Yes(vec![version.to_string()]));
                        }
                        "not-installed" | "config-files" => {}
                        _ => broken = true,
                    }
                }
                Ok(if broken {
                    Installed::Broken
                } else {
                    Installed::No
                })
            }
            Self::Dnf => {
                let out = run(
                    "rpm",
                    &[
                        "-q",
                        "--qf",
                        "%|EPOCH?{%{EPOCH}:}|%{VERSION}-%{RELEASE}\n",
                        name,
                    ],
                )?;
                let lines: Vec<String> = out.stdout.lines().map(str::to_string).collect();
                match lines.first() {
                    Some(_) if out.status.success() => Ok(Installed::Yes(lines)),
                    Some(line) if line.ends_with(" is not installed") => Ok(Installed::No),
                    _ => bail!("rpm -q failed {}", out.failure()),
                }
            }
        }
    }

    /// Require a real package of exactly this name. apt would otherwise read some names
    /// as patterns, and both tools install something else for a virtual name. Returns
    /// `false` if nothing is known by the name.
    fn exists(self, name: &str) -> Result<bool> {
        let (found, providers) = match self {
            Self::Apt => {
                let policy = run_ok("apt-cache", &["policy", name])?.stdout;
                let found = policy_field(&policy, name, "Candidate:")
                    .is_some_and(|candidate| candidate != "(none)");
                let mut providers = vec![];
                if !found {
                    let shown = run("apt-cache", &["showpkg", name])?.stdout;
                    // Only trust the answer if it is about this exact name.
                    if shown.lines().next() == Some(&format!("Package: {name}")) {
                        providers = shown
                            .lines()
                            .skip_while(|l| !l.starts_with("Reverse Provides:"))
                            .skip(1)
                            .filter_map(|l| l.split_whitespace().next().map(str::to_string))
                            .collect();
                    }
                }
                (found, providers)
            }
            Self::Dnf => {
                let listed = run("dnf", &["-q", "list", name])?;
                // Without the metadata of a repository, dnf cannot say what there is.
                let none = listed.stderr.contains("No matching Packages");
                if !listed.status.success() && !none {
                    bail!("dnf list failed: {}", listed.explain());
                }
                let found = listed.stdout.lines().any(|line| {
                    let first = line.split_whitespace().next().unwrap_or_default();
                    first == name || first.rsplit_once('.').is_some_and(|(n, _)| n == name)
                });
                let mut providers = vec![];
                if !found {
                    let out = run(
                        "dnf",
                        &[
                            "-q",
                            "repoquery",
                            "--qf",
                            "%{name}\n",
                            "--whatprovides",
                            name,
                        ],
                    )?;
                    providers = out.stdout.split_whitespace().map(str::to_string).collect();
                }
                (found, providers)
            }
        };
        let mut providers = providers;
        providers.sort();
        providers.dedup();
        if !providers.is_empty() {
            bail!(
                "{name} is a virtual package provided by {}; declare one of those",
                providers.join(", ")
            );
        }
        Ok(found)
    }

    /// The versions that the repositories have, newest first.
    fn versions(self, name: &str) -> Result<Vec<String>> {
        Ok(match self {
            Self::Apt => {
                let shown = run_ok("apt-cache", &["madison", name])?.stdout;
                let lines = shown.lines().filter(|line| !line.ends_with(" Sources"));
                let versions = lines.filter_map(|line| line.split('|').nth(1));
                let mut versions: Vec<_> = versions.map(|v| v.trim().to_string()).collect();
                versions.dedup();
                versions
            }
            Self::Dnf => {
                let listed = run("dnf", &["-q", "list", "--showduplicates", name])?;
                if !listed.status.success() && !listed.stderr.contains("No matching Packages") {
                    bail!("dnf list failed: {}", listed.explain());
                }
                listed_versions(&listed.stdout, name)
            }
        })
    }

    /// Whether a newer version than the installed one is available.
    fn outdated(self, name: &str) -> Result<bool> {
        match self {
            Self::Apt => {
                let policy = run_ok("apt-cache", &["policy", name])?.stdout;
                let installed = policy_field(&policy, name, "Installed:");
                let candidate = policy_field(&policy, name, "Candidate:");
                Ok(candidate.is_some_and(|c| c != "(none)" && Some(c) != installed))
            }
            Self::Dnf => {
                // Mostly there is none, and then this is the only question.
                let all = ["--disableexcludes=all", "--disableplugin=versionlock", name];
                if !dnf_has_update(&all)? {
                    return Ok(false);
                }
                if !dnf_has_update(&[name])? {
                    bail!("{name} has an update that dnf is configured to exclude or lock");
                }
                Ok(true)
            }
        }
    }

    /// How to release a package that is held at its version, if it is.
    fn held(self, name: &str) -> Result<Option<&'static str>> {
        Ok(match self {
            Self::Apt => {
                let held = run_ok("apt-mark", &["showhold"])?.stdout;
                held.lines().any(|l| l == name).then_some("apt-mark unhold")
            }
            // dnf says nothing of a lock. The file is only there with its plugin.
            Self::Dnf => {
                let locks = fs::read_to_string("/etc/dnf/plugins/versionlock.list");
                locked(&locks.unwrap_or_default(), name).then_some("dnf versionlock delete")
            }
        })
    }

    /// Which of these installed packages are only there because another one needed them, so that
    /// `autoremove` may take them.
    fn brought_along(self, names: &[&str]) -> Result<Vec<String>> {
        let auto = match self {
            Self::Apt => {
                // apt-mark takes nearly half a second, so ask only about those that its file names.
                let marks = fs::read_to_string(APT_MARKS).ok();
                let marked = |name: &&str| marks.as_ref().is_none_or(|m| brought_by_apt(m, name));
                let names: Vec<&str> = names.iter().copied().filter(marked).collect();
                if names.is_empty() {
                    return Ok(vec![]);
                }
                let mut args = vec!["showauto"];
                args.extend(names);
                run_ok("apt-mark", &args)?.stdout
            }
            Self::Dnf => {
                // dnf takes a second to answer, so what is known counts until something else changes.
                let changed = || {
                    let at = fs::metadata(DNF_HISTORY).map(|m| (m.mtime(), m.mtime_nsec()));
                    at.map_or(String::new(), |at| format!("{at:?}"))
                };
                let now = changed();
                let known = state::file(&state::dir()?, "wanted-packages.json");
                let mut wanted: BTreeMap<String, String> = state::read_map(&known)?;
                wanted.retain(|_, at| *at == now);
                if now.is_empty() || names.iter().any(|name| !wanted.contains_key(*name)) {
                    let args = [
                        "-q",
                        "repoquery",
                        "--userinstalled",
                        "--qf",
                        "%{name}\n%{name}.%{arch}\n",
                    ];
                    // dnf also touches its history when it only reads it. So the time that counts is the one after that, if
                    // nothing else changed what is in there meanwhile.
                    let content = || fs::read(DNF_HISTORY).ok().map(|bytes| sha256_hex(&bytes));
                    let before = content();
                    let listed = run_ok("dnf", &args)?.stdout;
                    let now = changed();
                    let listed = listed.split_whitespace();
                    wanted = listed.map(|name| (name.into(), now.clone())).collect();
                    if before.is_some() && before == content() {
                        state::write_map(&known, &wanted)?;
                    }
                }
                let missing = names.iter().filter(|name| !wanted.contains_key(**name));
                missing.copied().collect::<Vec<_>>().join("\n")
            }
        };
        Ok(auto.lines().map(str::to_string).collect())
    }

    /// Mark packages as wanted.
    fn mark(self, names: &[&str]) -> Result<()> {
        let mut args = match self {
            Self::Apt => vec!["manual"],
            Self::Dnf => vec!["-q", "-y", "mark", "install"],
        };
        args.extend(names);
        let program = match self {
            Self::Apt => "apt-mark",
            Self::Dnf => "dnf",
        };
        succeeded(program, &args, &run_in_turn(program, &args)?)
    }

    /// Refresh the index. Returns what went wrong, if anything did.
    fn refresh(self) -> Result<Option<String>> {
        let out = match self {
            Self::Apt => run_in_turn("apt-get", &["-y", "-q", "-o", STRICT, "update"])?,
            Self::Dnf => run_in_turn("dnf", &["-q", "-y", "makecache", "--refresh"])?,
        };
        Ok((!out.status.success()).then(|| reason(&out.explain())))
    }

    /// Refresh the index, unless this run did, or it is recent enough for `"latest"`.
    /// Returns what went wrong, if anything did.
    fn refresh_if_old(self, installing: bool) -> Result<Option<String>> {
        if let Some((at, failure)) = REFRESHED.with_borrow(Clone::clone)
            && !self.sources_changed(at)
        {
            return Ok(failure);
        }
        // Its time is that of the last refresh of any run.
        let stamp = state::file(&state::dir()?, "package-index");
        if !installing
            && let Ok(at) = fs::metadata(&stamp).and_then(|meta| meta.modified())
            && at.elapsed().is_ok_and(|age| age < MAX_AGE)
            && !self.sources_changed(at)
            && !self.index_is_empty()?
        {
            return Ok(None);
        }
        let at = SystemTime::now();
        let failure = self.refresh()?;
        match &failure {
            Some(failure) => complain!(
                "{} the package index could not be refreshed: {failure}",
                crate::output::warning()
            ),
            None => fs::File::create(&stamp)
                .and_then(|file| file.set_modified(at))
                .with_context(|| format!("writing {}", stamp.display()))?,
        }
        REFRESHED.set(Some((at, failure.clone())));
        Ok(failure)
    }

    /// Whether the repositories were changed after `time`, so that the index lacks some.
    fn sources_changed(self, time: SystemTime) -> bool {
        match self {
            Self::Apt => {
                let dir = Path::new("/etc/apt/sources.list.d");
                let files = fs::read_dir(dir).into_iter().flatten().flatten();
                let mut paths: Vec<PathBuf> = files.map(|file| file.path()).collect();
                paths.extend([dir.into(), "/etc/apt/sources.list".into()]);
                paths.iter().any(|path| changed_after(path, time))
            }
            // dnf notices that itself.
            Self::Dnf => false,
        }
    }

    /// Whether nothing is known yet of what the repositories have.
    fn index_is_empty(self) -> Result<bool> {
        Ok(match self {
            Self::Apt => !lists_repositories(&run_ok("apt-cache", &["policy"])?.stdout),
            // dnf downloads it when it is not there.
            Self::Dnf => false,
        })
    }
}

/// Whether the file of apt says that a package came along with another one, for any architecture.
fn brought_by_apt(marks: &str, name: &str) -> bool {
    let name = name.split(':').next().unwrap_or(name);
    marks.split("\n\n").any(|block| {
        block
            .lines()
            .any(|line| line.strip_prefix("Package: ") == Some(name))
            && block.lines().any(|line| line == "Auto-Installed: 1")
    })
}

/// The versions of `name` in what `dnf list --showduplicates` prints, newest first. It breaks a line
/// that is too long for its columns.
fn listed_versions(listed: &str, name: &str) -> Vec<String> {
    let headings = ["Installed Packages", "Available Packages"];
    let lines = listed.lines().filter(|line| !headings.contains(line));
    let words: Vec<&str> = lines.flat_map(str::split_whitespace).collect();
    let mut versions = vec![];
    for row in words.as_chunks::<3>().0 {
        let package = row[0].rsplit_once('.').map_or(row[0], |(name, _)| name);
        // What is only installed cannot be installed from a repository.
        let there = !row[2].starts_with('@');
        if there && (package == name || row[0] == name) && !versions.contains(&row[1].to_string()) {
            versions.push(row[1].to_string());
        }
    }
    versions.reverse();
    versions
}

/// Whether the list of dnf's versionlock has `name`. A line is `demo-0:1.0-1.*`, or starts with `!`
/// for a version that is excluded.
fn locked(list: &str, name: &str) -> bool {
    let mut lines = list.lines().map(str::trim);
    lines.any(|line| !line.starts_with(['#', '!']) && line.rsplitn(3, '-').nth(2) == Some(name))
}

/// Whether `apt-cache policy` shows the packages of any repository.
fn lists_repositories(policy: &str) -> bool {
    policy.lines().any(|line| line.ends_with(" Packages"))
}

/// By the time of the last change to the file or its details, as a copy can keep an old one.
fn changed_after(path: &Path, time: SystemTime) -> bool {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    let (Ok(meta), Ok(since)) = (fs::metadata(path), since) else {
        return false;
    };
    let changed = (meta.ctime(), meta.ctime_nsec());
    changed > (since.as_secs() as i64, i64::from(since.subsec_nanos()))
}

/// The first error of apt or dnf, without the rest of their output.
fn reason(output: &str) -> String {
    let error = |line: &str| {
        let text = line.strip_prefix("E: ").or(line.strip_prefix("Error: "));
        text.map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    let first = output.lines().find_map(error);
    first.unwrap_or_else(|| output.to_string())
}

fn dnf_has_update(args: &[&str]) -> Result<bool> {
    let mut all = vec!["-q", "check-update"];
    all.extend_from_slice(args);
    let out = run("dnf", &all)?;
    match out.status.code() {
        Some(0) => Ok(false),
        Some(100) => Ok(true),
        _ => bail!("dnf check-update failed: {}", out.explain()),
    }
}

impl Package {
    fn targets(&self) -> Vec<&str> {
        self.name.all().iter().map(String::as_str).collect()
    }

    fn several(&self) -> bool {
        matches!(self.name, OneOrMore::Several(_))
    }

    /// Whether an installed package is as declared, apart from newer versions.
    fn accepts(&self, installed: &Installed) -> bool {
        let pin = self.version.as_ref();
        let fetched = self.fetched.borrow();
        let fits = |v: &String| {
            pin.is_none_or(|pin| version_matches(pin, v))
                && fetched.as_ref().is_none_or(|f| f.is(v))
        };
        matches!(installed, Installed::Yes(versions) if versions.iter().any(fits))
    }

    fn plan(&self, provider: Provider, name: &str) -> Result<Option<Change>> {
        let installed = provider.installed(name)?;
        let accepted = self.accepts(&installed);
        let change = match (self.ensure, installed) {
            (Ensure::Absent, Installed::No) => None,
            (Ensure::Absent, Installed::Broken) => Some(("incomplete".into(), "absent")),
            (Ensure::Absent, Installed::Yes(v)) => Some((v.join(", "), "absent")),
            (Ensure::Present, Installed::No) => Some(("absent".into(), "present")),
            (Ensure::Latest, Installed::No) => Some(("absent".into(), "latest")),
            (_, Installed::Broken) => Some(("incomplete".into(), "present")),
            (Ensure::Present, Installed::Yes(v)) => match &self.version {
                Some(pin) if !accepted => Some((v.join(", "), pin.as_str())),
                _ => None,
            },
            (Ensure::Latest, Installed::Yes(v)) => {
                provider.outdated(name)?.then_some((v.join(", "), "latest"))
            }
        };
        Ok(change.map(|(old, new)| Change::new("ensure", old, new).of(name)))
    }

    /// Why a package may exist after all, for the error that it does not.
    fn excuse(&self, ctx: &Context, failure: Option<String>) -> String {
        match failure {
            Some(failure) => format!("; the package index could not be refreshed: {failure}"),
            None if !self.refresh => {
                " in the package index, which is not refreshed with refresh = false".into()
            }
            None if ctx.check => " in the package index, which check mode does not refresh".into(),
            None => String::new(),
        }
    }

    /// The newest version that fits the pin.
    fn choose(&self, provider: Provider, name: &str, pin: &str) -> Result<String> {
        let versions = provider.versions(name)?;
        let found = versions.iter().find(|v| version_matches(pin, v));
        found.cloned().with_context(|| match versions.as_slice() {
            [] => format!("the repositories have no version of {name}"),
            some => {
                let shown = some.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                let more = if some.len() > 5 {
                    " and older ones"
                } else {
                    ""
                };
                format!("there is no version {pin} of {name}; the repositories have {shown}{more}")
            }
        })
    }

    /// What to change so that the packages are as declared, with those of the repositories.
    fn check_repositories(&self, ctx: &Context, provider: Provider) -> Result<Vec<Change>> {
        let mut failure = None;
        if self.refresh && !ctx.check && self.ensure != Ensure::Absent {
            let mut installing = false;
            for name in self.targets() {
                installing |= !self.accepts(&provider.installed(name)?);
            }
            if installing || self.ensure == Ensure::Latest {
                failure = provider.refresh_if_old(installing)?;
            }
        }

        let mut changes = vec![];
        for name in self.targets() {
            let Some(change) = self.plan(provider, name)? else {
                continue;
            };
            if let Some(release) = provider.held(name)? {
                bail!("{name} is held; release it with {release}");
            }
            let unsure = ctx.may_be_supplied()
                || (ctx.check && self.refresh && provider.index_is_empty()?);
            if self.ensure != Ensure::Absent
                && matches!(provider.installed(name)?, Installed::No)
                && ctx.need(provider.exists(name))? == Some(false)
                && !unsure
            {
                bail!("no package named {name}{}", self.excuse(ctx, failure));
            }
            if let Some(pin) = &self.version
                && !unsure
                && let Err(error) = self.choose(provider, name, pin)
            {
                bail!("{error}{}", self.excuse(ctx, failure));
            }
            changes.push(change);
        }
        Ok(changes)
    }

    /// Install, upgrade or remove what `check` found.
    fn change(&self, changes: &[Change]) -> Result<()> {
        let provider = Provider::detect()?;
        let (marks, changes): (Vec<_>, Vec<_>) =
            changes.iter().partition(|c| c.property == "wanted");
        if !marks.is_empty() {
            let names: Vec<&str> = marks.iter().filter_map(|c| c.item.as_deref()).collect();
            provider.mark(&names)?;
        }
        if changes.is_empty() {
            return Ok(());
        }
        let names: Vec<&str> = changes.iter().filter_map(|c| c.item.as_deref()).collect();
        let file = self.fetched.borrow().as_ref().map(Fetched::path);
        match (provider, self.ensure) {
            (Provider::Apt, Ensure::Present) if let Some(file) = &file => {
                apt_get(&["--allow-downgrades", "install", file])?;
            }
            (Provider::Dnf, Ensure::Present) if let Some(file) = &file => {
                dnf(&["install", file])?;
            }
            (Provider::Apt, Ensure::Absent) => {
                let mut args = vec!["remove"];
                args.extend(&names);
                apt_get(&args)?;
            }
            (Provider::Apt, _) => match &self.version {
                Some(pin) => {
                    let version = self.choose(provider, names[0], pin)?;
                    let pinned = format!("{}={version}", names[0]);
                    apt_get(&["--allow-downgrades", "install", &pinned])?;
                }
                None => {
                    let mut args = vec!["install"];
                    args.extend(&names);
                    apt_get(&args)?;
                }
            },
            (Provider::Dnf, Ensure::Absent) => {
                // As apt does. Another declaration may be about what this one brought along.
                let mut args = vec!["--setopt=clean_requirements_on_remove=False", "remove"];
                args.extend(&names);
                dnf(&args)?;
            }
            (Provider::Dnf, _) => {
                // dnf "install" leaves installed packages alone, so upgrades are separate.
                let mut install = vec![];
                let mut upgrade = vec![];
                for name in &names {
                    match &self.version {
                        Some(pin) => {
                            // With an epoch, dnf cannot take it for the name of another package.
                            let version = self.choose(provider, name, pin)?;
                            let epoch = if version.contains(':') { "" } else { "0:" };
                            install.push(format!("{name}-{epoch}{version}"));
                        }
                        None if self.ensure == Ensure::Latest
                            && matches!(provider.installed(name)?, Installed::Yes(_)) =>
                        {
                            upgrade.push(name.to_string());
                        }
                        None => install.push(name.to_string()),
                    }
                }
                for (action, packages) in [("install", install), ("upgrade", upgrade)] {
                    if !packages.is_empty() {
                        let mut args = vec![action];
                        args.extend(packages.iter().map(String::as_str));
                        dnf(&args)?;
                    }
                }
            }
        }
        // A successful exit is not proof that the request was met.
        for change in changes {
            let name = change.item.as_deref().unwrap_or_default();
            let state = provider.installed(name)?;
            match (self.ensure, &state) {
                (Ensure::Absent, Installed::No) => {}
                (Ensure::Absent, _) => {
                    bail!("the package manager succeeded, but {name} is still installed")
                }
                (_, Installed::No) => bail!(
                    "the package manager succeeded, but {name} is not installed; another package \
                     may have replaced it"
                ),
                (_, Installed::Broken) => {
                    bail!("the package manager succeeded, but {name} is only partly installed")
                }
                (Ensure::Latest, Installed::Yes(v)) if change.old == v.join(", ") => {
                    bail!(
                        "the package manager skipped the update of {name}, which is still at {}",
                        v.join(", ")
                    )
                }
                (_, Installed::Yes(v)) if !self.accepts(&state) => {
                    bail!(
                        "the package manager succeeded, but {name} is at {}",
                        v.join(", ")
                    )
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Resource for Package {
    const TYPE: &'static str = "Package";
    const NAMED_BY: &'static [&'static str] = &["name"];
    const GET: Option<&'static str> = Some("{}");
    type Handle = PackageHandle;
    fn name(&self) -> String {
        self.targets().join(", ")
    }

    fn keys(&self) -> Vec<String> {
        self.targets().iter().map(|n| n.to_string()).collect()
    }

    fn validate(&self) -> Result<()> {
        if self.targets().is_empty() {
            bail!("name must not be an empty list");
        }
        for name in self.targets() {
            if name.contains('/') || name.ends_with(".deb") || name.ends_with(".rpm") {
                bail!(
                    "name is the name of a package, not of a file, but it is {name:?}; to install a file, set \
                     source to its path, and name to the package in it"
                );
            }
            // Names are passed to apt-get and dnf, where a leading "-" is an option and
            // a trailing "-" means "remove".
            let ok = name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && !name.ends_with('-')
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-._:~".contains(c));
            if !ok {
                bail!("invalid package name {name:?}");
            }
        }
        if let Some(version) = &self.version {
            if self.several() || self.ensure != Ensure::Present {
                bail!("version needs a single package and ensure = \"present\"");
            }
            let exact = version.strip_suffix('*').unwrap_or(version);
            let ok = exact.starts_with(|c: char| c.is_ascii_alphanumeric())
                // apt takes this for "remove". With a `*`, the version comes from the repositories.
                && !version.ends_with('-')
                && exact
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-._:~^".contains(c));
            if !ok {
                bail!("invalid version {version:?}");
            }
        }
        self.validate_source()
    }

    fn sources(&self) -> Vec<&Path> {
        let used = self.ensure != Ensure::Absent && self.address().is_none();
        let source = self.source.iter().filter(|_| used);
        source.map(PathBuf::as_path).collect()
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let provider = Provider::detect()?;
        let mut changes = match &self.source {
            Some(source) if self.ensure != Ensure::Absent => {
                let change = self.check_source(ctx, provider, source)?;
                change.into_iter().collect()
            }
            _ => self.check_repositories(ctx, provider)?,
        };
        if self.ensure != Ensure::Absent {
            let mut installed = self.targets();
            // Installing marks it too.
            installed.retain(|name| {
                let is_new = |c: &Change| c.old == "absent" && c.item.as_deref() == Some(*name);
                !changes.iter().any(is_new)
            });
            if !installed.is_empty() {
                let auto = provider.brought_along(&installed)?.into_iter();
                changes.extend(auto.map(|name| Change::new("wanted", false, true).of(&name)));
            }
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()> {
        // Stopped halfway, dpkg and rpm can leave a broken package database.
        command::to_the_end(|| self.change(changes))?;
        match self.fetched.take() {
            Some(fetched) => self.note_origin(ctx, &fetched),
            None => Ok(()),
        }
    }

    fn state(&self) -> Result<Self::Handle> {
        let provider = Provider::detect()?;
        let mut versions = BTreeMap::new();
        for name in self.targets() {
            if let Installed::Yes(mut all) = provider.installed(name)?
                && let Some(version) = all.pop()
            {
                versions.insert(name.to_string(), version);
            }
        }
        let all = versions.len() == self.targets().len();
        let one = match &self.name {
            OneOrMore::One(one) => Some(one),
            OneOrMore::Several(_) => None,
        };
        Ok(PackageHandle {
            name: self.name.clone(),
            ensure: if all { "present" } else { "absent" }.into(),
            version: one.and_then(|name| versions.get(name).cloned()),
            versions: one.is_none().then_some(versions),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn lists_what_is_installed() {
        let text = "installed\tzsh\t5.9-8\tarm64\nconfig-files\told\t1\tall\n\
                    installed\tgpg-pubkey\t1-2\t(none)\ninstalled\tbash\t1:5.2\tarm64\nodd\n";
        let all = listed(text);
        let names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["bash", "zsh"]);
        assert_eq!(all[0].version, "1:5.2");
    }

    #[test]
    fn knows_an_empty_index() {
        let empty =
            "Package files:\n 100 /var/lib/dpkg/status\n     release a=now\nPinned packages:\n";
        assert!(!lists_repositories(empty));
        let one = " 500 http://deb.debian.org/debian trixie/main arm64 Packages\n";
        assert!(lists_repositories(&format!("{empty}{one}")));
    }

    #[test]
    fn gives_the_first_reason() {
        let apt =
            "E: Failed to fetch http://a/Packages  403  Forbidden\nE: Some index files failed\n";
        assert_eq!(
            reason(apt),
            "Failed to fetch http://a/Packages 403 Forbidden"
        );
        assert_eq!(reason("Error: no metadata\nHit:1"), "no metadata");
        assert_eq!(reason("something else"), "something else");
    }

    #[test]
    fn notices_changed_files() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let hour = Duration::from_secs(3600);
        assert!(changed_after(file.path(), SystemTime::now() - hour));
        assert!(!changed_after(file.path(), SystemTime::now() + hour));
        assert!(!changed_after(Path::new("/none"), SystemTime::now() - hour));
    }

    #[test]
    fn reads_the_marks_of_apt() {
        let marks = "Package: a\nArchitecture: arm64\nAuto-Installed: 1\n\nPackage: ab\nArchitecture: arm64\nAuto-Installed: 0\n\n";
        assert!(brought_by_apt(marks, "a") && brought_by_apt(marks, "a:arm64"));
        assert!(!brought_by_apt(marks, "ab") && !brought_by_apt(marks, "b"));
    }

    #[test]
    fn version_pins() {
        assert!(version_matches("1.26.3-1", "1.26.3-1"));
        assert!(version_matches("1.26.*", "1.26.3-1"));
        assert!(version_matches("1.26.*", "2:1.26.3-1"));
        assert!(version_matches("2:1.26.3-1", "2:1.26.3-1"));
        assert!(version_matches("0:1.26.3-1", "1.26.3-1"));
        assert!(!version_matches("1.26", "1.26.3-1"));
    }

    #[test]
    fn a_prefix_may_end_in_a_dash() {
        let validate = |version: &str| {
            let fields = serde_json::json!({ "name": "a", "version": version });
            serde_json::from_value::<Package>(fields)
                .unwrap()
                .validate()
        };
        assert!(validate("1.26.3-*").is_ok());
        let error = validate("1.26.3-").unwrap_err().to_string();
        assert_eq!(error, "invalid version \"1.26.3-\"");
    }

    #[test]
    fn parameters() {
        let package = |fields: serde_json::Value| -> Result<()> {
            serde_json::from_value::<Package>(fields)?.validate()
        };
        let sha = "a".repeat(64);
        for good in [
            json!({ "name": "a", "source": "files/a.deb" }),
            json!({ "name": "a", "source": "/opt/-a b.rpm" }),
            json!({ "name": "a", "source": "https://example.org/a.deb" }),
            json!({ "name": "a", "source": "http://example.org/a.deb", "sha256": sha }),
            json!({ "name": "a", "source": "files/a.deb", "ensure": "absent" }),
        ] {
            package(good.clone()).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
        for (bad, why) in [
            (json!({ "name": "/opt/a.deb" }), "set source to its path"),
            (json!({ "name": "a.rpm" }), "set source to its path"),
            (
                json!({ "name": ["a"], "source": "a.deb" }),
                "a single package",
            ),
            (
                json!({ "name": "a", "source": "a.deb", "version": "1" }),
                "without version",
            ),
            (
                json!({ "name": "a", "source": "a.deb", "ensure": "latest" }),
                "latest",
            ),
            (json!({ "name": "a", "source": "" }), "must not be empty"),
            (
                json!({ "name": "a", "source": "a.deb", "sha256": sha }),
                "only used with an address",
            ),
            (
                json!({ "name": "a", "sha256": sha }),
                "only used with an address",
            ),
            (
                json!({ "name": "a", "source": "http://example.org/a.deb" }),
                "set sha256",
            ),
            (
                json!({ "name": "a", "source": "https://e.org/a", "sha256": "1" }),
                "64 hexadecimal",
            ),
        ] {
            let error = package(bad.clone()).unwrap_err().to_string();
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn reads_the_versions_of_dnf() {
        let listed = "Installed Packages\ndemo.noarch 1.5-1 @local\nAvailable Packages\n\
                      demo.noarch 1.0-1 local\ndemo.noarch\n   2:1.5-1\n  local\n\
                      demo-1tools.noarch 9-1 local\n";
        assert_eq!(listed_versions(listed, "demo"), ["2:1.5-1", "1.0-1"]);
        assert!(listed_versions("", "demo").is_empty());
    }

    #[test]
    fn reads_the_locks_of_dnf() {
        let list = "# Added lock on Mon\ndemo-0:1.0-1.*\n!other-0:1.0-1.*\n";
        assert!(locked(list, "demo"));
        assert!(!locked(list, "other") && !locked(list, "dem"));
    }

    #[test]
    fn reads_only_the_exact_policy_block() {
        let policy = "xyz-one:\n  Installed: (none)\n  Candidate: 1.0\nfoo:\n  Candidate: 2.0\n";
        assert_eq!(policy_field(policy, "xyz.", "Candidate:"), None);
        assert_eq!(
            policy_field(policy, "foo", "Candidate:").as_deref(),
            Some("2.0")
        );
        assert_eq!(
            policy_field(policy, "foo:arm64", "Candidate:").as_deref(),
            Some("2.0")
        );
    }
}
