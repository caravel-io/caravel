//! The address of a module's documentation, for editors to link to.
//!
//! `caravel module build` writes a page of Markdown for each resource into the module's `docs`
//! folder. The websites of git hosts show such files, so the address follows from the
//! repository that the module is in.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::git::Locked;
use super::{Module, Origin};
use crate::command;
use crate::docs::{self, BOOK};
use crate::resource::Kind;

/// The folder in a module with its pages.
pub const FOLDER: &str = "docs";

/// The pages of a module: what they should be, and what is there.
pub struct Pages {
    pub folder: PathBuf,
    pub wanted: BTreeMap<PathBuf, String>,
    /// Every page in the folder, also those that people wrote themselves.
    pub found: BTreeMap<PathBuf, Vec<u8>>,
}

impl Pages {
    pub fn of(module: &Module) -> Result<Self> {
        let folder = module.base.join(FOLDER);
        let page = |r: &Kind| (folder.join(file_name(r)), docs::resource_page(r));
        let wanted = module.kinds().into_iter().map(page).collect();
        let mut found = BTreeMap::new();
        if folder.is_dir() {
            for entry in fs::read_dir(&folder)? {
                let path = entry?.path();
                if path.extension().is_some_and(|e| e == "md") {
                    let text =
                        fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
                    found.insert(path, text);
                }
            }
        }
        Ok(Self {
            folder,
            wanted,
            found,
        })
    }

    /// Whether `caravel module build` wrote this page.
    pub fn is_built(text: &[u8]) -> bool {
        text.starts_with(docs::BUILT.as_bytes())
    }

    /// Whether the module has built pages that are not what they would be now.
    pub fn are_stale(&self) -> bool {
        let mut built = self.found.iter().filter(|(_, text)| Self::is_built(text));
        let current = |(path, text): (&PathBuf, &Vec<u8>)| {
            (self.wanted.get(path)).is_some_and(|wanted| wanted.as_bytes() == text)
        };
        match built.clone().count() {
            0 => false,
            n => n != self.wanted.len() || !built.all(current),
        }
    }
}

pub fn file_name(resource: &Kind) -> String {
    let (_, name) = resource.name.split_once('.').unwrap_or_default();
    format!("{name}.md")
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    command::git(dir, args).ok().flatten()
}

/// The website of a repository, from the address git uses for it. Leaves out any user name and
/// password, as these end up in what editors show.
pub fn website(remote: &str) -> Option<String> {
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

pub fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Where the files of a branch, or of a commit, are on a website.
fn files(website: &str, version: &str, is_commit: bool) -> String {
    let kind = match website.split('/').nth(2) {
        Some("codeberg.org") if is_commit => "src/commit",
        Some("codeberg.org") => "src/branch",
        Some("bitbucket.org") => "src",
        // GitHub and GitLab, also a company's own.
        _ => "blob",
    };
    format!("{website}/{kind}/{}", encode(version))
}

/// The address of each resource's page, in the order of [`Module::kinds`]. Only for pages that
/// were pushed, as far as git knows here, so that no link leads nowhere.
pub fn links(module: &Module) -> Vec<Option<String>> {
    match &module.origin {
        Some(Origin::Git { locked, dir }) => return downloaded(module, locked, dir),
        // It has the pages, but shows them nowhere.
        Some(Origin::Server(_)) => return vec![None; module.kinds().len()],
        None => {}
    }
    if module.is_built_in() {
        let page = |r: &Kind| Some(format!("{BOOK}{}/", docs::extras_page(r)));
        return module.kinds().into_iter().map(page).collect();
    }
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
        let folder = format!(
            "{}/{}{FOLDER}",
            files(&website, branch, false),
            encode(prefix)
        );
        Some((folder, pushed))
    };
    let found = found();
    let link = |resource: &Kind| {
        let (folder, pushed) = found.as_ref()?;
        let name = file_name(resource);
        let path = format!("{FOLDER}/{name}");
        pushed
            .lines()
            .any(|p| p == path)
            .then(|| format!("{folder}/{name}"))
    };
    module.kinds().into_iter().map(link).collect()
}

/// The same for a module from git, whose pages are those of the commit that is used.
fn downloaded(module: &Module, locked: &Locked, dir: &Path) -> Vec<Option<String>> {
    let folder = website(&locked.pin.git).map(|website| {
        let files = files(&website, &locked.commit, true);
        let dir = dir.join(FOLDER);
        format!("{files}/{}", encode(&dir.to_string_lossy()))
    });
    let link = |resource: &Kind| {
        let name = file_name(resource);
        let there = module.base.join(FOLDER).join(&name).is_file();
        Some(format!("{}/{name}", folder.as_ref().filter(|_| there)?))
    };
    module.kinds().into_iter().map(link).collect()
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
            files("https://codeberg.org/me/x", "main", false),
            "https://codeberg.org/me/x/src/branch/main"
        );
        assert_eq!(encode("my docs/é#"), "my%20docs/%C3%A9%23");
    }
}
