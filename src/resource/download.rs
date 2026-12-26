//! Files fetched from the web.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Result, bail};

use super::common::PATH;
use super::package::Provider;
use crate::command;

/// Download `url` to `path`, using what every system of the family has. The address shows in
/// the list of processes. A file larger than `limit` is an error. An `https` one is never redirected to one that is not.
pub fn download(
    url: &str,
    path: &Path,
    limit: Option<u64>,
    timeout: Option<Duration>,
) -> Result<()> {
    let mut command = match Provider::detect()? {
        // Debian has no curl unless it is installed. This fetches as apt itself does.
        Provider::Apt => {
            let mut command = Command::new("/usr/lib/apt/apt-helper");
            command.args(["download-file", url]).arg(path);
            command
        }
        Provider::Dnf => {
            let allowed = match url.starts_with("https://") {
                true => "=https",
                false => "=http,https",
            };
            let mut command = Command::new("curl");
            command
                .args(["--fail", "--silent", "--show-error", "--location"])
                .args(["--proto", allowed, "--proto-redir", allowed, "--output"])
                .arg(path);
            if let Some(limit) = limit {
                command.args(["--max-filesize", &limit.to_string()]);
            }
            command.args(["--", url]);
            command
        }
    };
    let output = command::run(command.env("PATH", PATH).env("LC_ALL", "C"), timeout)?;
    if !output.status.success() {
        bail!("downloading {url} failed: {}", output.explain());
    }
    if limit.is_some_and(|l| std::fs::metadata(path).is_ok_and(|m| m.len() > l)) {
        bail!("{url} is larger than expected");
    }
    Ok(())
}
