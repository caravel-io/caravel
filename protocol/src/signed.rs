//! Releases of Caravel, and how to know that they are ours.
//!
//! A release has one list with the SHA-256 of each of its files, and one signature, over that list. The version is in the list, so an old
//! release cannot pass for a new one. The private key is with a person, and neither on GitHub nor on any server. Whoever is about to
//! keep or install a package checks both here, whatever checked them before.

use std::collections::BTreeMap;

use anyhow::{Context as _, Result, bail};
use minisign_verify::{PublicKey, Signature};

/// The list, and its signature.
pub const SUMS: &str = "SHA256SUMS";
pub const SIGNATURE: &str = "SHA256SUMS.minisig";

/// The most that either may take.
pub const MOST_LISTED: u64 = 64 * 1024;

/// The first version that can upgrade itself, and so the oldest that a host can go back to.
const FIRST: Version = Version([0, 5, 0]);

const KEYS: &str = include_str!("../release-keys.txt");

/// Everyone knows the private half of this one, so what is released must never accept it. A debug build does, and one with the feature
/// `test-key`, which the system tests use.
const TEST_KEYS: &str = match cfg!(any(debug_assertions, feature = "test-key")) {
    true => include_str!("../test-keys.txt"),
    false => "",
};

/// Such as `0.5.0`. There are no others, as packages would write them in another way.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Version([u32; 3]);

impl Version {
    pub fn parse(text: &str) -> Result<Self> {
        let number = |part: &str| {
            let is_plain =
                (1..=6).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
            let is_plain = is_plain && (part == "0" || !part.starts_with('0'));
            is_plain.then(|| part.parse().ok()).flatten()
        };
        let parts: Option<Vec<u32>> = text.split('.').map(number).collect();
        match parts.and_then(|parts| parts.try_into().ok()) {
            Some(parts) => Ok(Self(parts)),
            None => bail!("a version is three numbers, such as 0.5.0"),
        }
    }

    /// The same, for one that a host is to have.
    pub fn for_host(text: &str) -> Result<Self> {
        let version = Self::parse(text)?;
        if version < FIRST {
            bail!(
                "the oldest version that a host can change to is {FIRST}, as older ones cannot change again"
            );
        }
        Ok(version)
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

/// A kind of package.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Deb,
    Rpm,
}

/// What the package of a program for a system is called: of `caravel`, or `caravel-server`. `machine` is what `uname -m` says. Servers of any version have to find those of
/// any other, and so does the script that installs them, so these names stay.
pub fn package_name(program: &str, version: Version, kind: Kind, machine: &str) -> Result<String> {
    Ok(match (kind, machine) {
        (Kind::Deb, "x86_64") => format!("{program}_{version}-1_amd64.deb"),
        (Kind::Deb, "aarch64") => format!("{program}_{version}-1_arm64.deb"),
        (Kind::Rpm, "x86_64" | "aarch64") => format!("{program}-{version}-1.{machine}.rpm"),
        _ => bail!("there are no packages of Caravel for {machine}"),
    })
}

/// The packages that a version can have.
pub fn package_names(version: Version) -> Vec<String> {
    let kinds = [Kind::Deb, Kind::Rpm];
    let all = kinds
        .iter()
        .flat_map(|kind| ["x86_64", "aarch64"].map(|machine| (*kind, machine)));
    all.filter_map(|(kind, machine)| package_name("caravel", version, kind, machine).ok())
        .collect()
}

/// A release whose signature is right.
#[derive(Debug)]
pub struct Release {
    pub version: Version,
    files: BTreeMap<String, String>,
}

impl Release {
    /// Read the list of a release, if one of our keys signed it.
    pub fn read(sums: &str, signature: &str) -> Result<Self> {
        Self::read_with(&[KEYS, TEST_KEYS].concat(), sums, signature)
    }

    fn read_with(keys: &str, sums: &str, signature: &str) -> Result<Self> {
        let keys = keys
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let keys = keys
            .map(PublicKey::from_base64)
            .collect::<Result<Vec<_>, _>>();
        let keys = keys.context("reading the keys that sign releases")?;
        if keys.is_empty() {
            bail!("this build of Caravel knows no key that signs releases, so it can accept none");
        }
        let signature =
            Signature::decode(signature).context("reading the signature of the release")?;
        // Before anything in the list is looked at.
        if !keys
            .iter()
            .any(|key| key.verify(sums.as_bytes(), &signature, false).is_ok())
        {
            bail!(
                "the release is not signed by the people who make Caravel, so nothing of it is used"
            );
        }
        Self::parse(sums).context("reading the list of the release")
    }

    fn parse(sums: &str) -> Result<Self> {
        let mut lines = sums.lines();
        let version = lines
            .next()
            .and_then(|line| line.strip_prefix("# caravel "));
        let version = Version::parse(version.context("it does not begin with a version")?)?;
        let mut files = BTreeMap::new();
        for line in lines.filter(|line| !line.starts_with('#')) {
            let (sha256, name) = line
                .split_once("  ")
                .context("a line has no hash and name")?;
            let is_hash = sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            let is_plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
            let is_name = !name.is_empty() && !name.starts_with('.') && name.bytes().all(is_plain);
            if !is_hash || !is_name || files.insert(name.into(), sha256.into()).is_some() {
                bail!("a line is not as it should be");
            }
        }
        Ok(Self { version, files })
    }

    /// The hash that a file of this release must have.
    pub fn sha256(&self, name: &str) -> Result<&str> {
        let found = self.files.get(name).map(String::as_str);
        found.with_context(|| format!("version {} has no {name}", self.version))
    }

    /// The packages of Caravel in it, and not those of the server.
    pub fn packages(&self) -> Vec<String> {
        let mut names = package_names(self.version);
        names.retain(|name| self.files.contains_key(name));
        names
    }
}

#[cfg(test)]
#[path = "../tests/signing/mod.rs"]
mod signing;

#[cfg(test)]
mod tests {
    use super::signing::Signer;
    use super::*;

    fn sums(version: &str) -> String {
        let hash = "a".repeat(64);
        format!(
            "# caravel {version}\n# commit abc\n{hash}  caravel_{version}-1_amd64.deb\n{hash}  caravel-server_{version}-1_amd64.deb\n"
        )
    }

    #[test]
    fn only_a_signed_list_is_read() {
        let (ours, other) = (Signer::new([1; 32]), Signer::new([2; 32]));
        let keys = format!("# ours\n{}\n", ours.public());
        let list = sums("0.5.1");
        let read = |list: &str, signature: &str| Release::read_with(&keys, list, signature);
        let release = read(&list, &ours.sign(&list)).unwrap();
        assert_eq!(release.version.to_string(), "0.5.1");
        assert_eq!(release.packages(), ["caravel_0.5.1-1_amd64.deb"]);
        assert!(release.sha256("caravel_0.5.1-1_amd64.deb").is_ok());
        assert!(release.sha256("caravel_0.5.1-1_arm64.deb").is_err());

        let says = |result: Result<Release>, text: &str| {
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains(text), "{error}");
        };
        says(read(&list, &other.sign(&list)), "not signed by");
        // Another version, another hash, or another line after signing.
        says(
            read(&list.replace("0.5.1", "0.5.2"), &ours.sign(&list)),
            "not signed by",
        );
        says(
            read(&(list.clone() + "\n"), &ours.sign(&list)),
            "not signed by",
        );
        says(read(&list, "rubbish"), "reading the signature");
        says(
            Release::read_with("# none yet\n", &list, &ours.sign(&list)),
            "knows no key",
        );
        // The spare key counts like the first.
        let both = format!("{}\n{}\n", other.public(), ours.public());
        assert!(Release::read_with(&both, &list, &ours.sign(&list)).is_ok());
    }

    #[test]
    fn the_keys_in_this_build_can_be_read() {
        let error = Release::read("x", &Signer::new([9; 32]).sign("x")).unwrap_err();
        assert!(error.to_string().contains("not signed by"), "{error:#}");
        // And the one for tests is what it says.
        assert!(TEST_KEYS.contains(&Signer::test().public()));
        assert!(!KEYS.contains(&Signer::test().public()));
    }

    /// Made with minisign 0.12, by a key that is gone.
    #[test]
    fn what_minisign_signs_is_accepted() {
        let key = "RWT/02Ag1JygsekoJFSIcgh+mplcLnIjSx2uTRofdrYlHIC8cjrgDGIP";
        let list = "# caravel 9.9.9\n# commit abc\n0000000000000000000000000000000000000000000000000000000000000000  caravel_9.9.9-1_amd64.deb\n";
        let signature = "untrusted comment: signature from minisign secret key\nRUT/02Ag1JygsYDIVNE1kmBaoJ+dQeKDnKMR5eZhTQ7xdFttyYaZDN8M0MBPJjDeW7ivRU5nulNklSbsObiKvzjvA2vcy+GpYQs=\ntrusted comment: caravel 9.9.9\nlr/7d/NxgJhjEF1Xycv78roG8ayScyt2NIKxQwu8Az3jNKjqEAnPpvHJZaloTyiHfBNWlXBt6zC5hRatiWDWBA==\n";
        assert!(Release::read_with(key, list, signature).is_ok());
        // Its comment is signed too.
        let changed = signature.replace("caravel 9.9.9", "caravel 9.9.8");
        assert!(Release::read_with(key, list, &changed).is_err());
    }

    /// The same with minisign 2.0.1, whose keys are of another kind, SLH-DSA. Ours are such ones.
    #[test]
    fn what_minisign_2_signs_is_accepted() {
        let key = include_str!("../tests/minisign2/key.pub");
        let list = include_str!("../tests/minisign2/SHA256SUMS");
        let signature = include_str!("../tests/minisign2/SHA256SUMS.minisig");
        assert!(signature.len() as u64 * 4 < MOST_LISTED);
        let release = Release::read_with(key, list, signature).unwrap();
        assert_eq!(release.version.to_string(), "9.9.9");
        for (list, signature) in [
            (list.replace("9.9.9", "9.9.8"), signature.to_string()),
            (
                list.to_string(),
                signature.replace("caravel 9.9.9", "caravel 9.9.8"),
            ),
        ] {
            assert!(Release::read_with(key, &list, &signature).is_err());
        }
        // Ours are of this kind, and there is a spare.
        let ours: Vec<&str> = KEYS.lines().filter(|line| line.starts_with("U0")).collect();
        assert_eq!(ours.len(), 2);
        assert_ne!(ours[0], ours[1]);
    }

    #[test]
    fn a_list_has_a_version_and_plain_names() {
        assert!(Release::parse(&sums("0.5.0")).is_ok());
        let hash = "a".repeat(64);
        for wrong in [
            String::new(),
            format!("{hash}  x\n"),
            "# caravel 0.5\n".into(),
            format!("# caravel 0.5.0\n{hash} x\n"),
            format!("# caravel 0.5.0\n{hash}  ../x\n"),
            format!("# caravel 0.5.0\n{hash}  .x\n"),
            format!("# caravel 0.5.0\n{}  x\n", hash.to_uppercase()),
            format!("# caravel 0.5.0\n{hash}  x\n{hash}  x\n"),
        ] {
            assert!(Release::parse(&wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn versions() {
        let parse = |text| Version::parse(text).unwrap();
        assert!(parse("0.10.0") > parse("0.9.9") && parse("1.0.0") > parse("0.10.0"));
        for wrong in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "01.2.3",
            "1.2.3-rc1",
            "1.2.+3",
            "1.2.1234567",
        ] {
            assert!(Version::parse(wrong).is_err(), "{wrong}");
        }
        assert!(Version::for_host("0.5.0").is_ok() && Version::for_host("0.4.0").is_err());
        let name = |kind, machine| package_name("caravel", parse("0.5.0"), kind, machine).unwrap();
        assert_eq!(name(Kind::Deb, "aarch64"), "caravel_0.5.0-1_arm64.deb");
        assert_eq!(name(Kind::Rpm, "aarch64"), "caravel-0.5.0-1.aarch64.rpm");
        assert!(package_name("caravel", parse("0.5.0"), Kind::Rpm, "riscv64").is_err());
    }
}
