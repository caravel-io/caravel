//! The packages that hosts have installed: reading what they send, and the commands that show it.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result, bail};
use caravel_devkit::common::sha256_hex;
use caravel_protocol::messages::{MOST_PACKAGES, PackageInfo, fits};
use caravel_protocol::output::plain;
use caravel_protocol::{complain, say};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use crate::cli::Format;
use crate::db::Db;
use crate::text::json;

/// The most text that is read. It becomes a tree, which takes more memory.
const MOST_TEXT: usize = 4 * 1024 * 1024;

/// What a report says about packages.
#[derive(Default)]
pub enum Sent {
    /// Nothing, as the host could not list them this time. What it sent before stays.
    #[default]
    Unknown,
    /// The host does not want the server to know.
    Off,
    Listed {
        /// Of the whole list, to see whether it is another one.
        hash: String,
        packages: BTreeSet<PackageInfo>,
    },
}

/// Tells `null` from a field that is not there.
pub fn field<'de: 'a, 'a, D: Deserializer<'de>>(
    from: D,
) -> Result<Option<Option<&'a RawValue>>, D::Error> {
    Option::<&RawValue>::deserialize(from).map(Some)
}

/// Check and cut what a host says.
pub fn read(sent: Option<Option<&RawValue>>) -> Result<Sent> {
    let text = match sent {
        None => return Ok(Sent::Unknown),
        Some(None) => return Ok(Sent::Off),
        Some(Some(text)) => text.get(),
    };
    if text.len() > MOST_TEXT {
        bail!("the list of packages is too large");
    }
    let list: Vec<PackageInfo> = serde_json::from_str(text).context("reading the packages")?;
    if list.len() > MOST_PACKAGES {
        bail!("there are too many packages");
    }
    let cut = |text: String, most: usize| -> String { text.chars().take(most).collect() };
    let packages: BTreeSet<PackageInfo> = list
        .into_iter()
        .map(|p| PackageInfo {
            name: cut(p.name, 200),
            version: cut(p.version, 200),
            arch: cut(p.arch, 50),
        })
        .collect();
    let hash = sha256_hex(&serde_json::to_vec(&packages)?);
    Ok(Sent::Listed { hash, packages })
}

/// Lines in columns, without what a terminal could act on.
fn table<const COLUMNS: usize>(rows: &[[String; COLUMNS]]) {
    let width = |n: usize| rows.iter().map(|r| r[n].chars().count()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..COLUMNS).map(width).collect();
    for row in rows {
        let cells = row.iter().zip(&widths);
        let cells: Vec<String> = cells.map(|(cell, w)| format!("{cell:<w$}")).collect();
        say!("{}", cells.join("  ").trim_end());
    }
}

/// `caravel-server packages [NAME] [--hosts HOSTS]`.
pub fn show(db: &Db, name: Option<&str>, hosts: &[String], format: Format) -> Result<()> {
    let hosts: Vec<String> = hosts.iter().map(|h| h.trim().to_lowercase()).collect();
    let is_wanted = |host: &str| hosts.is_empty() || hosts.iter().any(|h| fits(h, host));
    let installed = db.installed(name, is_wanted)?;
    let is_unused = |h: &&String| !installed.hosts.iter().any(|host| fits(h, host));
    if let Some(unused) = hosts.iter().find(is_unused) {
        bail!("there is no host {unused:?}");
    }
    // Not to be taken for hosts that do not have the package. Apart from the list, for whoever reads that
    // in a script.
    if !installed.silent.is_empty() {
        complain!("no list of packages from {}", some_of(&installed.silent));
    }
    if format == Format::Json {
        return json(&installed.found);
    }
    if installed.found.is_empty() {
        if installed.silent.len() < installed.hosts.len() || installed.hosts.is_empty() {
            let name = name.map_or_else(String::new, |name| format!(" {}", plain(name, 200)));
            say!("no host has sent a package{name}");
        }
        return Ok(());
    }
    let mut rows = vec![["HOST", "PACKAGE", "VERSION", "ARCH"].map(String::from)];
    rows.extend(installed.found.iter().map(|f| {
        [
            f.host.clone(),
            plain(&f.package.name, 200),
            plain(&f.package.version, 200),
            plain(&f.package.arch, 50),
        ]
    }));
    table(&rows);
    Ok(())
}

/// Names for a message, which may be of all hosts.
fn some_of(names: &[String]) -> String {
    match names.len().checked_sub(10) {
        Some(rest @ 1..) => format!("{} and {rest} more", names[..10].join(", ")),
        _ => names.join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Report<'a> {
        #[serde(default, borrow, deserialize_with = "field")]
        packages: Option<Option<&'a RawValue>>,
    }

    fn sent(text: &str) -> Result<Sent> {
        read(serde_json::from_str::<Report>(text)?.packages)
    }

    #[test]
    fn what_hosts_say_is_checked() {
        assert!(matches!(sent("{}").unwrap(), Sent::Unknown));
        assert!(matches!(sent(r#"{"packages": null}"#).unwrap(), Sent::Off));
        let one = |name: &str| format!(r#"{{"name": "{name}", "version": "1", "arch": "all"}}"#);
        let list = |all: &[String]| format!(r#"{{"packages": [{}]}}"#, all.join(","));
        let read = |all: &[String]| match sent(&list(all)).unwrap() {
            Sent::Listed { hash, packages } => (hash, packages),
            _ => panic!("no list"),
        };
        // The order says nothing, and neither do repetitions.
        let (a, b) = (one("a"), one("b"));
        let (hash, packages) = read(&[b.clone(), a.clone(), b.clone()]);
        assert_eq!(packages.len(), 2);
        assert_eq!(read(&[a.clone(), b]).0, hash);
        assert_ne!(read(std::slice::from_ref(&a)).0, hash);
        let (_, long) = read(&[one(&"x".repeat(5000))]);
        assert_eq!(long.first().unwrap().name.len(), 200);
        for bad in [
            r#"{"packages": 1}"#.into(),
            r#"{"packages": ["a"]}"#.into(),
            r#"{"packages": [{"name": "a"}]}"#.into(),
            list(&vec![a; MOST_PACKAGES + 1]),
            list(&[one(&"x".repeat(MOST_TEXT))]),
        ] {
            assert!(sent(&bad).is_err(), "{bad:.40}");
        }
    }
}
