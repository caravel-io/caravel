//! `caravel module outdated`: which modules have a newer version.

use std::path::Path;

use anyhow::{Result, bail};
use caravel_protocol::module::release_numbers;
use caravel_protocol::release::{Forge, website};
use clap::Args;
use serde::Serialize;

use super::TokenFile;
use crate::cli::Format;
use crate::module::git::{Pin, Version, short, tags};
use crate::module::lock::{Entry, Lock};
use crate::output;
use crate::project::{CONFIG_FILE, Dependency, modules_of};
use crate::uplink::access;

pub const HELP: &str = "Show which modules from git or a server have a newer version.

It asks the repositories and servers in Caravel.toml, and changes nothing. A version is newer if its number is, as in
v1.2.0 after v1.1.0. Tags that are no version, and those such as v2.0.0-rc1 that come before a release, do not count. For
a module that follows a branch, it says whether the branch has moved since the commit in Caravel.lock.

To move to a newer version, change the tag in Caravel.toml and run `caravel module update`, which shows what is
different.";

#[derive(Args)]
pub struct Options {
    /// Only this module
    module: Option<String>,
    /// How to print
    #[arg(long, value_enum, default_value_t = Format::Text)]
    output: Format,
    #[command(flatten)]
    token: TokenFile,
}

/// What is known about one module.
#[derive(Serialize)]
struct Found {
    name: String,
    /// The tag, branch or commit in `Caravel.toml`.
    version: String,
    /// The newest version, if that is another one.
    newer: Option<String>,
    /// Where it says what is new in it.
    notes: Option<String>,
    /// Why it cannot be told.
    error: Option<String>,
}

/// The newest of these releases, if it is newer than `tag`.
fn newer(tag: &str, all: &[String]) -> Option<String> {
    let (newest, name) = (all.iter())
        .filter_map(|tag| Some((release_numbers(tag)?, tag)))
        .max()?;
    // One before a release, such as v2.0.0-rc1, is older than that release.
    let (now, is_before) = match tag.split_once('-') {
        Some((release, _)) => (release_numbers(release), true),
        None => (release_numbers(tag), false),
    };
    let is_newer = now.is_none_or(|now| newest > now || is_before && newest == now);
    (is_newer && name != tag).then(|| name.clone())
}

/// Where GitHub and GitLab show the notes of a release.
fn notes(git: &str, tag: &str) -> Option<String> {
    let website = website(git)?;
    Some(Forge::of(&website)?.notes(&website, tag))
}

fn from_git(pin: &Pin, locked: Option<&Entry>) -> Result<(Option<String>, Option<String>)> {
    match &pin.version {
        Version::Tag(tag) => {
            let newer = newer(tag, &tags(&pin.git)?);
            let notes = newer.as_ref().and_then(|tag| notes(&pin.git, tag));
            Ok((newer, notes))
        }
        Version::Branch(_) => {
            let now = pin.clone().resolve()?.commit;
            let moved = !matches!(locked, Some(Entry::Git(locked)) if locked.commit == now);
            Ok((moved.then(|| short(&now).to_string()), None))
        }
        // Someone chose this very commit.
        Version::Rev(_) => Ok((None, None)),
    }
}

pub fn run(base: &Path, options: Options) -> Result<bool> {
    access::use_token_file(options.token.token_file);
    let modules = modules_of(base)?;
    let lock = Lock::read(base)?;
    let wanted = |name: &str| options.module.as_deref().is_none_or(|only| only == name);
    let mut all = vec![];
    let mut add = |name: &str, version: String, found: Result<(Option<String>, Option<String>)>| {
        let error = found.as_ref().err().map(|e| format!("{e:#}"));
        let (newer, notes) = found.unwrap_or_default();
        all.push(Found {
            name: name.into(),
            version,
            newer,
            notes,
            error,
        });
    };
    for (name, from) in modules.downloaded().filter(|(name, _)| wanted(name)) {
        let locked = lock.dependencies.get(name);
        match from {
            Dependency::Git { pin, .. } => {
                let version = match (&pin.version, locked) {
                    (Version::Branch(branch), Some(Entry::Git(locked))) => {
                        format!("{branch} ({})", short(&locked.commit))
                    }
                    (version, _) => version.to_string(),
                };
                add(name, version, from_git(pin, locked));
            }
            Dependency::Server(pin) => {
                let found = pin.tags(name).map(|tags| (newer(&pin.tag, &tags), None));
                add(name, pin.tag.clone(), found);
            }
            Dependency::Path(_) => {}
        }
    }
    if let Some(only) = options.module.filter(|_| all.is_empty()) {
        bail!("there is no module {only:?} from git or a server in {CONFIG_FILE}");
    }
    let good = all.iter().all(|found| found.error.is_none());
    if let Format::Json = options.output {
        let mut json = serde_json::to_vec_pretty(&all)?;
        json.push(b'\n');
        output::data(&json)?;
        return Ok(good);
    }
    if all.is_empty() {
        say!("no modules from git or a server in {CONFIG_FILE}");
    }
    for found in all {
        let Found { name, version, .. } = found;
        match (found.error, found.newer, found.notes) {
            (Some(why), ..) => complain!("{} {name}: {why}", output::error()),
            (_, Some(newer), Some(notes)) => say!("{name}: {version} -> {newer}, see {notes}"),
            (_, Some(newer), None) => say!("{name}: {version} -> {newer}"),
            _ => say!("{name}: {version}, nothing newer"),
        }
    }
    Ok(good)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_number_is_newer() {
        let tags = [
            "v1.0.0",
            "v1.10.0",
            "v1.9.0",
            "v2.0.0-rc1",
            "latest",
            "v3",
            "x9.0.0",
        ]
        .map(String::from);
        let is = |tag: &str| newer(tag, &tags);
        assert_eq!(is("v1.0.0").as_deref(), Some("v1.10.0"));
        assert_eq!(is("1.9.0").as_deref(), Some("v1.10.0"));
        assert_eq!(is("v1.10.0"), None);
        assert_eq!(is("v2.0.0"), None);
        assert_eq!(is("v1.10.0-rc1").as_deref(), Some("v1.10.0"));
        // A tag that is no version can be anything.
        assert_eq!(is("latest").as_deref(), Some("v1.10.0"));
        assert_eq!(newer("v1.0.0", &tags[4..]), None);
        // As the server counts them.
        let by_date = ["v2026.01.0", "v2026.02.0"].map(String::from);
        assert_eq!(newer("v2026.01.0", &by_date).as_deref(), Some("v2026.02.0"));
    }

    #[test]
    fn notes_are_where_the_repository_is() {
        let at = |git| notes(git, "v1.0.0");
        assert_eq!(
            at("git@github.com:me/x.git").unwrap(),
            "https://github.com/me/x/releases/tag/v1.0.0"
        );
        assert_eq!(
            at("https://token@gitlab.example.org/a/x").unwrap(),
            "https://gitlab.example.org/a/x/-/releases/v1.0.0"
        );
        assert_eq!(at("/srv/x.git"), None);
    }
}
