//! The address of a module's documentation, for editors to link to.
//!
//! `caravel module build` writes a page of Markdown for each resource into the module's `docs`
//! folder. The websites of git hosts show such files, so the address follows from the
//! repository that the module is in.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::{LuauResource, Module};
use crate::command;

/// The folder in a module with its pages.
pub const FOLDER: &str = "docs";

pub fn file_name(resource: &LuauResource) -> String {
    let (_, name) = resource.kind.name.split_once('.').unwrap_or_default();
    format!("{name}.md")
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    let output = command::run_ok(&mut command, Some(Duration::from_secs(5))).ok()?;
    Some(output.stdout)
}

/// The website of a repository, from the address git uses for it. Leaves out any user name and
/// password, as these end up in what editors show.
fn website(remote: &str) -> Option<String> {
    let (host, path) = if let Some((scheme, rest)) = remote.split_once("://") {
        if !["https", "http", "ssh", "git"].contains(&scheme) {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next()?;
        // The port of a web address is the website's own, unlike that of the others.
        if scheme.starts_with("http") {
            (host, path)
        } else {
            (host.split(':').next()?, path)
        }
    } else {
        // git@github.com:owner/name.git
        let (host, path) = remote.split_once(':')?;
        if host.contains('/') {
            return None;
        }
        (host.rsplit('@').next()?, path)
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("https://{host}/{}", encode(path)))
}

fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Where the files of `branch` are on a website.
fn files(website: &str, branch: &str) -> String {
    let kind = match website.split('/').nth(2) {
        Some("codeberg.org") => "src/branch",
        Some("bitbucket.org") => "src",
        // GitHub and GitLab, also a company's own.
        _ => "blob",
    };
    format!("{website}/{kind}/{}", encode(branch))
}

/// The address of each resource's page, in the order of `module.resources`. Only for pages that
/// were pushed, as far as git knows here, so that no link leads nowhere.
pub fn links(module: &Module) -> Vec<Option<String>> {
    let found = || {
        let dir = &module.base;
        if !dir.join(FOLDER).is_dir() {
            return None;
        }
        let place = git(
            dir,
            &["rev-parse", "--show-prefix", "--abbrev-ref", "@{upstream}"],
        )?;
        let (prefix, upstream) = place.split_once('\n')?;
        let upstream = upstream.trim_end();
        let (remote, branch) = upstream.split_once('/')?;
        let pushed = git(
            dir,
            &["ls-tree", "--name-only", upstream, &format!("{FOLDER}/")],
        )?;
        let website = website(git(dir, &["remote", "get-url", remote])?.trim_end())?;
        let folder = format!("{}/{}{FOLDER}", files(&website, branch), encode(prefix));
        Some((folder, pushed))
    };
    let found = found();
    let link = |resource: &LuauResource| {
        let (folder, pushed) = found.as_ref()?;
        let name = file_name(resource);
        let path = format!("{FOLDER}/{name}");
        pushed
            .lines()
            .any(|p| p == path)
            .then(|| format!("{folder}/{name}"))
    };
    module.resources.iter().map(link).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websites_follow_from_what_git_uses() {
        for remote in [
            "https://github.com/me/my-module.git",
            "https://github.com/me/my-module",
            "https://me:secret@github.com/me/my-module.git/",
            "git@github.com:me/my-module.git",
            "ssh://git@github.com:2222/me/my-module.git",
        ] {
            let expected = Some("https://github.com/me/my-module".into());
            assert_eq!(website(remote), expected, "{remote}");
        }
        for remote in ["/srv/git/x.git", "../x", "file:///srv/x.git", "./a:b", ""] {
            assert_eq!(website(remote), None, "{remote}");
        }
        assert_eq!(
            files("https://codeberg.org/me/x", "main"),
            "https://codeberg.org/me/x/src/branch/main"
        );
        assert_eq!(encode("my docs/é#"), "my%20docs/%C3%A9%23");
    }
}
