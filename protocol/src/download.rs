//! Files fetched from the web.

use std::fs;
use std::io::{Read, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use sha2::{Digest, Sha256};

use caravel_devkit::command;
use caravel_devkit::common::tool;

use crate::address::without_password;

/// For what can be large.
pub const TIMEOUT: Option<Duration> = Some(Duration::from_secs(3600));

/// Whether there is a program with this name.
pub fn on_path(program: &str) -> bool {
    std::env::split_paths(&command::search_path()).any(|dir| dir.join(program).is_file())
}

/// Whether this system uses apt. Some repositories have an apt for systems that use dnf.
pub fn has_apt() -> bool {
    on_path("apt-get") && !(on_path("dnf") && Path::new("/etc/redhat-release").exists())
}

/// Whether a `source` is an address, rather than a path.
pub fn is_address(source: &str) -> bool {
    source
        .split_once("://")
        .is_some_and(|(scheme, _)| !scheme.contains('/'))
}

/// Refuse an address that cannot be downloaded, or whose content nothing vouches for.
pub fn check_address(url: &str, sha256: Option<&str>) -> Result<()> {
    let secure = url.starts_with("https://");
    let odd = |c: char| c.is_whitespace() || c.is_control();
    if !secure && !url.starts_with("http://") || url.contains(odd) {
        bail!("source must be an https:// address or a file in the project");
    }
    if !secure && sha256.is_none() {
        bail!(
            "anyone on the network could change an http:// download; use https://, or set sha256"
        );
    }
    Ok(())
}

/// Check the form of a `sha256` parameter.
pub fn check_sha256(sha256: Option<&str>) -> Result<()> {
    match sha256.filter(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit())) {
        Some(sha256) => bail!("sha256 must be 64 hexadecimal digits, got {sha256:?}"),
        None => Ok(()),
    }
}

/// Refuse what came from `source` if its hash is not the one declared.
pub fn expect_sha256(source: &str, found: &str, wanted: Option<&str>) -> Result<()> {
    match wanted.filter(|wanted| !wanted.eq_ignore_ascii_case(found)) {
        Some(wanted) => bail!(
            "{} is not the file expected: its sha256 is {found}, not {wanted}",
            without_password(source, source)
        ),
        None => Ok(()),
    }
}

/// The hash of a file of any size.
pub fn sha256_of(path: &Path) -> Result<String> {
    let file = fs::File::open(path).with_context(|| format!("reading {}", path.display()))?;
    sha256_from(file).with_context(|| format!("reading {}", path.display()))
}

/// The hash of what an open file holds, without having all of it in memory.
pub fn sha256_from(mut file: impl Read) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buffer[..n]);
    }
}

/// Undo the `%40` of an address.
fn unquoted(text: &str) -> String {
    let mut out = vec![];
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let digits = after.get(..2).filter(|_| first == b'%');
        match digits.and_then(|d| hex::decode(d).ok()) {
            Some(byte) => {
                out.extend(byte);
                rest = &after[2..];
            }
            None => {
                out.push(first);
                rest = after;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The user and password in an address as a line for apt's `auth.conf`, as every user can see the
/// arguments of a program. `None` if there are none, or if such a line cannot hold them.
fn login(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let (user, _) = host.rsplit_once('@')?;
    let (name, password) = user.split_once(':').unwrap_or((user, ""));
    let (name, password) = (unquoted(name), unquoted(password));
    let odd = |word: &str| word.contains(|c: char| c.is_whitespace() || c.is_control());
    if name.is_empty() || odd(&name) || odd(&password) {
        return None;
    }
    let machine = rest[user.len() + 1..].split(['?', '#']).next()?;
    let mut line = format!("machine {scheme}://{machine} login {name}");
    if !password.is_empty() {
        line += &format!(" password {password}");
    }
    Some(line + "\n")
}

/// The space that everything in `path` takes. What goes away meanwhile counts for nothing.
fn space(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    let inside = match meta.is_dir() {
        true => fs::read_dir(path).into_iter().flatten().flatten(),
        false => return meta.blocks() * 512,
    };
    meta.blocks() * 512 + inside.map(|entry| space(&entry.path())).sum::<u64>()
}

/// Run a program that writes into `folder`, and stop it when that takes more than `limit` bytes.
pub fn run_limited(
    command: &mut Command,
    timeout: Option<Duration>,
    folder: &Path,
    limit: u64,
    too_large: &dyn Fn() -> anyhow::Error,
) -> Result<command::Output> {
    let mut next = Instant::now();
    let mut watch = || {
        let start = Instant::now();
        if start < next {
            return Ok(());
        }
        if space(folder) > limit {
            return Err(too_large());
        }
        // Looking at many files takes a while, and the program should get most of the time.
        next = Instant::now() + (start.elapsed() * 10).max(Duration::from_millis(100));
        Ok(())
    };
    let output = command::run_watched(command, timeout, &mut watch)?;
    match space(folder) > limit {
        true => Err(too_large()),
        false => Ok(output),
    }
}

/// That a download is larger than its `limit`.
#[derive(Debug)]
pub struct TooLarge(String);

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TooLarge {}

/// What only root may see, as every user can read the list of processes.
fn secret_file(text: &str) -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new().context("making a temporary file")?;
    file.write_all(text.as_bytes())?;
    Ok(file)
}

fn apt(url: &str, shown: &str, path: &Path, secret: &Path) -> Command {
    let mut command = tool("/usr/lib/apt/apt-helper");
    // The file belongs to root, so apt's own user could not write it, and would say so first.
    command.args(["-o", "APT::Sandbox::User=root"]);
    let url = match login(url) {
        Some(_) => {
            command.args(["-o", &format!("Dir::Etc::netrc={}", secret.display())]);
            shown
        }
        None => url,
    };
    command.args(["download-file", url]).arg(path);
    command
}

/// Also on a Mac, where people add modules to a project.
fn with_curl(
    url: &str,
    path: &Path,
    limit: Option<u64>,
    run: &dyn Fn(&mut Command) -> Result<command::Output>,
) -> Result<command::Output> {
    let allowed = match url.starts_with("https://") {
        true => "=https",
        false => "=http,https",
    };
    let mut command = tool("curl");
    command
        .args(["--fail", "--silent", "--show-error", "--location"])
        // A server that sends nothing for a minute has stopped.
        .args([
            "--connect-timeout",
            "30",
            "--speed-limit",
            "1",
            "--speed-time",
            "60",
        ])
        // Or brackets in the address would stand for several.
        .arg("--globoff")
        .args(["--proto", allowed, "--proto-redir", allowed, "--output"])
        .arg(path);
    if let Some(limit) = limit {
        command.args(["--max-filesize", &limit.to_string()]);
    }
    let quoted = url.replace('\\', r"\\").replace('"', "\\\"");
    let secret = secret_file(&format!("url = \"{quoted}\"\n"))?;
    command.arg("--config").arg(secret.path());
    run(&mut command)
}

/// Download `url` to `path`, using what every system of the family has. A password in the address
/// is not in the list of processes, nor in errors. With a `limit`, the file must be the only one in its
/// folder, and a larger one is an error. An `https` one is never redirected to one that is not.
pub fn download(
    url: &str,
    path: &Path,
    limit: Option<u64>,
    timeout: Option<Duration>,
) -> Result<()> {
    let shown = without_password(url, url);
    let too_large = |limit: u64| {
        let message = format!("{shown} is larger than {limit} bytes, which is the limit here");
        TooLarge(message).into()
    };
    let run = |command: &mut Command| match (limit, path.parent()) {
        (Some(limit), Some(folder)) => {
            // The folder takes some space itself.
            let most = limit.saturating_add(64 * 1024);
            run_limited(command, timeout, folder, most, &|| too_large(limit))
        }
        _ => command::run(command, timeout),
    };
    let nothing = || fs::metadata(path).map_or(0, |m| m.len()) == 0;
    // As apt does it itself, with its settings for a proxy. Debian has no curl unless it is installed.
    let mut output = match has_apt() {
        true => {
            let secret = secret_file(login(url).as_deref().unwrap_or_default())?;
            run(&mut apt(url, &shown, path, secret.path()))?
        }
        false => with_curl(url, path, limit, &run)?,
    };
    // apt's program writes nothing, and succeeds, if the server does not say how much there is.
    if has_apt() && output.status.success() && nothing() && on_path("curl") {
        output = with_curl(url, path, limit, &run)?;
    }
    if !output.status.success() {
        // What curl says when the server tells the size.
        if let (Some(63), Some(limit)) = (output.code(), limit) {
            return Err(too_large(limit));
        }
        let why = without_password(&output.explain(), url);
        bail!("downloading {shown} failed: {why}");
    }
    if nothing() {
        let why = match has_apt() && !on_path("curl") {
            true => {
                "the server sent nothing, or did not say how much; the latter works if curl is installed"
            }
            false => "the server sent nothing",
        };
        bail!("downloading {shown} failed: {why}");
    }
    match limit {
        Some(limit) if fs::metadata(path)?.len() > limit => Err(too_large(limit)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert!(is_address("https://example.org/x") && is_address("HTTPS://example.org/x"));
        assert!(!is_address("files/x") && !is_address("/srv/https://x"));
        let sha = "a".repeat(64);
        assert!(check_address("https://example.org/[x]", None).is_ok());
        assert!(check_address("http://example.org/x", Some(&sha)).is_ok());
        for bad in [
            "http://example.org/x",
            "ftp://example.org/x",
            "https://a/b c",
        ] {
            assert!(check_address(bad, None).is_err(), "{bad}");
        }
        assert!(check_address("https://a/b\0", Some(&sha)).is_err());
    }

    #[test]
    fn a_password_goes_in_a_file() {
        let line = |url| login(url).unwrap_or_default();
        assert_eq!(
            line("https://ann:s%40c@e.org:8443/a/x?t=1"),
            "machine https://e.org:8443/a/x login ann password s@c\n"
        );
        assert_eq!(line("http://ann@e.org"), "machine http://e.org login ann\n");
        for none in [
            "https://e.org/a@b",
            "https://a%20b:c@e.org/",
            "https://:x@e.org/",
        ] {
            assert_eq!(line(none), "", "{none}");
        }
    }

    #[test]
    fn another_hash_is_refused_without_showing_a_password() {
        let url = "https://ann:pw@example.org/x";
        assert!(expect_sha256(url, "ab", None).is_ok());
        assert!(expect_sha256(url, "ab", Some("AB")).is_ok());
        let error = expect_sha256(url, "ab", Some("cd"))
            .unwrap_err()
            .to_string();
        assert!(error.starts_with("https://example.org/x is not"), "{error}");
    }
}
