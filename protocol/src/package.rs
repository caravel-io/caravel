//! The code of a module as one file, for a server that keeps modules.
//!
//! It is compressed JSON with the path and the content of each file. A format such as tar could also hold
//! links, owners, devices and modes, all of which whoever unpacks it would have to refuse. This cannot say any of that.
//! The same files always give the same bytes, and so the same SHA-256. `docs/dev/SERVER_SECURITY.md` has the rules.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use caravel_devkit::command;
use caravel_devkit::common::sha256_hex;

use crate::download::sha256_of;
use crate::messages::{AccessToken, Psk};
use crate::module::{CARGO, DESCRIPTION, FOLDER, HostedModule, Stored};
use crate::release::{LIMIT, file_name, read_sums, sums_name};

/// The most that a package may take, and what is in it.
pub const MOST_PACKED: u64 = 10 * 1024 * 1024;
const MOST_UNPACKED: u64 = 64 * 1024 * 1024;
const MOST_FILES: usize = 5000;
/// Of a path, and of the parts in it.
const LONGEST: usize = 500;
const DEEPEST: usize = 20;
/// Changes with the format.
const FORMAT: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    format: u32,
    files: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    #[serde(flatten)]
    content: Content,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Content {
    Text(String),
    /// What is not UTF-8.
    Base64(String),
}

/// A file of a module: its path in it, with `/`, and what is in it.
pub type File = (String, Vec<u8>);

/// Whether a file of a module's folder goes into its package. Hidden ones do not, nor what was compiled.
pub fn belongs(path: &str) -> bool {
    let mut parts = path.split('/');
    let hidden = parts.clone().any(|part| part.starts_with('.'));
    let compiled = match parts.next() {
        Some("target") => true,
        Some(FOLDER) => path != format!("{FOLDER}/{DESCRIPTION}"),
        _ => false,
    };
    !hidden && !compiled
}

/// Refuse a path that could lead anywhere but to a plain file below the module's folder.
fn check_path(path: &str) -> Result<()> {
    let odd = |c: char| c.is_control() || c == '\\';
    let plain = |part: &str| !part.is_empty() && !part.starts_with('.') && part.len() <= 255;
    let fine = path.len() <= LONGEST
        && !path.contains(odd)
        && path.split('/').all(plain)
        && path.split('/').count() <= DEEPEST
        && belongs(path);
    if !fine {
        bail!("{path:?} is not a path that a module can have");
    }
    Ok(())
}

pub fn check_count(files: usize) -> Result<()> {
    if files > MOST_FILES {
        bail!("a module can have at most {MOST_FILES} files, and this has {files}");
    }
    Ok(())
}

/// Refuse files that are too much for one package, by their sizes.
pub fn check_size(size: u64) -> Result<()> {
    if size > MOST_UNPACKED {
        let most = MOST_UNPACKED / 1024 / 1024;
        bail!("the files of a module can take {most} MB together, and these take more");
    }
    Ok(())
}

pub fn pack(mut files: Vec<File>) -> Result<Vec<u8>> {
    check_count(files.len())?;
    check_size(files.iter().map(|(_, content)| content.len() as u64).sum())?;
    files.sort();
    let entry = |(path, content): File| {
        check_path(&path)?;
        let content = match String::from_utf8(content) {
            Ok(text) => Content::Text(text),
            Err(e) => Content::Base64(STANDARD.encode(e.as_bytes())),
        };
        Ok(Entry { path, content })
    };
    let files = files.into_iter().map(entry).collect::<Result<_>>()?;
    let json = serde_json::to_vec(&Package {
        format: FORMAT,
        files,
    })?;
    if json.len() as u64 > MOST_UNPACKED {
        bail!("the files of the module are too large together");
    }
    let mut packed = GzEncoder::new(vec![], Compression::best());
    packed.write_all(&json)?;
    let packed = packed.finish()?;
    if packed.len() as u64 > MOST_PACKED {
        let most = MOST_PACKED / 1024 / 1024;
        bail!("the files of a module can take {most} MB compressed, and these take more");
    }
    Ok(packed)
}

/// Write the files of a package into `folder`, which is new and empty. Its hash was compared already.
pub fn unpack(packed: &[u8], folder: &Path) -> Result<()> {
    let mut json = vec![];
    GzDecoder::new(packed)
        .take(MOST_UNPACKED + 1)
        .read_to_end(&mut json)
        .context("it is not a module's package")?;
    if json.len() as u64 > MOST_UNPACKED {
        bail!("it unpacks to too much");
    }
    let package: Package = serde_json::from_slice(&json).context("it is not a module's package")?;
    if package.format != FORMAT {
        bail!("it is for another version of Caravel");
    }
    check_count(package.files.len())?;
    // All of them, before the first one is written.
    package.files.iter().try_for_each(|f| check_path(&f.path))?;
    for Entry { path, content } in package.files {
        let content = match content {
            Content::Text(text) => text.into_bytes(),
            Content::Base64(text) => STANDARD.decode(text).context("reading a file in it")?,
        };
        let to = folder.join(&path);
        let write = || -> Result<()> {
            fs::create_dir_all(to.parent().unwrap_or(folder))?;
            // Fails for a path that is there twice.
            fs::File::create_new(&to)?.write_all(&content)?;
            Ok(())
        };
        write().with_context(|| format!("writing {path:?}"))?;
    }
    Ok(())
}

/// Every file below `dir`, in order. Leaves out what is hidden, folders that are links, and the
/// `target` folder of Rust code.
pub fn files_below(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let context = || format!("listing {}", folder.display());
        for entry in fs::read_dir(&folder).with_context(context)? {
            let entry = entry?;
            let name = entry.file_name();
            let compiled = name == "target" && folder.join("Cargo.toml").is_file();
            if name.to_string_lossy().starts_with('.') || compiled {
                continue;
            }
            let into = if entry.file_type()?.is_dir() {
                &mut folders
            } else {
                &mut found
            };
            into.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// The files of the module in `folder` that belong in its package. In a git repository, these are the ones that
/// are committed, and changes that are not are an error.
pub fn files_of(folder: &Path) -> Result<Vec<File>> {
    let repository = folder.ancestors().map(|above| above.join(".git"));
    let paths = match repository.into_iter().find(|git| git.exists()) {
        Some(git) => committed(folder, &git)?,
        None => {
            let mut paths = vec![];
            for path in files_below(folder)? {
                let path = path.strip_prefix(folder)?;
                let path = path.to_str().with_context(|| {
                    format!("the name of {} is not valid UTF-8", path.display())
                })?;
                paths.push(path.to_string());
            }
            paths
        }
    };
    let mut files = vec![];
    let mut size = 0;
    let paths: Vec<String> = paths.into_iter().filter(|path| belongs(path)).collect();
    if paths.is_empty() {
        bail!(
            "nothing in {} is a file of a module that is committed",
            folder.display()
        );
    }
    check_count(paths.len())?;
    for path in paths {
        let full = folder.join(&path);
        let context = || format!("reading {}", full.display());
        let meta = fs::symlink_metadata(&full).with_context(context)?;
        if !meta.is_file() {
            bail!(
                "{} is not a plain file, and a module that is published can have no others",
                full.display()
            );
        }
        size += meta.len();
        check_size(size)?;
        let content = fs::read(&full).with_context(context)?;
        // Easily left beside the module by whoever publishes it, and then every host could read it.
        if let Some(what) = key_in(&String::from_utf8_lossy(&content)) {
            bail!(
                "{} holds {what}, which must not be in a module, as every host can read that",
                full.display()
            );
        }
        files.push((path, content));
    }
    Ok(files)
}

/// What kind of key is in this text, if there is a whole one. Text that only explains what they look like has none.
fn key_in(text: &str) -> Option<&'static str> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    text.split(|c| !is_part(c)).find_map(|word| {
        let secrets = word.to_ascii_uppercase();
        if AccessToken::parse(word).is_ok() {
            Some("an access token")
        } else if Psk::parse(word).is_ok() {
            Some("a pre-shared key")
        } else if secrets.starts_with("AGE-SECRET-KEY-1") && secrets.len() == 74 {
            Some("a private key for secrets")
        } else {
            None
        }
    })
}

/// A version that can be published.
pub struct Version {
    pub module: HostedModule,
    /// Its package.
    pub code: Vec<u8>,
    /// Where the binaries are, by system.
    pub artifacts: BTreeMap<String, PathBuf>,
}

/// The module in `folder` as a version, with the binaries that `caravel module build --release` left
/// in `artifacts/release`. Runs nothing of it.
pub fn version(name: &str, tag: &str, folder: &Path) -> Result<Version> {
    let code = pack(files_of(folder)?)?;
    let mut version = Version {
        module: HostedModule {
            name: name.into(),
            tag: tag.into(),
            code: Stored {
                sha256: sha256_hex(&code),
                size: code.len() as u64,
            },
            artifacts: BTreeMap::new(),
        },
        code,
        artifacts: BTreeMap::new(),
    };
    if folder.join(CARGO).is_file() {
        let release = folder.join(FOLDER).join("release");
        let sums = release.join(sums_name(name));
        let text = fs::read_to_string(&sums).with_context(|| {
            let sums = sums.display();
            format!("reading {sums}; `caravel module build --release` writes it")
        })?;
        let artifacts = read_sums(name, &text).with_context(|| sums.display().to_string())?;
        for (system, wanted) in artifacts {
            let path = release.join(file_name(name, &system));
            let sha256 = sha256_of(&path)?;
            if sha256 != wanted {
                bail!("{} is not the binary in {}", path.display(), sums.display());
            }
            let size = fs::metadata(&path)?.len();
            (version.module.artifacts).insert(system.clone(), Stored { sha256, size });
            version.artifacts.insert(system, path);
        }
    }
    version.module.check(LIMIT)?;
    Ok(version)
}

/// The files in git below `folder`, which is at `prefix` in the repository.
fn committed(folder: &Path, repository: &Path) -> Result<Vec<String>> {
    // Git refuses the repositories of others, as their settings can run programs. Root is trusted anyway, and
    // on a server, root's clone is read by the user of the server.
    let of_root =
        fs::symlink_metadata(repository).is_ok_and(|meta| meta.is_dir() && meta.uid() == 0);
    let trust: &[&str] = match of_root {
        true => &["-c", "safe.directory=*"],
        false => &[],
    };
    let git = |args: &[&str]| -> Result<String> {
        let output = command::git(folder, &[trust, args].concat())?;
        output.with_context(|| {
            format!(
                "git {} failed in {}, which must belong to whoever runs this, or to root",
                args[0],
                folder.display()
            )
        })
    };
    let prefix = git(&["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim_end_matches('\n');
    let status = git(&[
        "status",
        "--porcelain",
        "--no-renames",
        "-z",
        "--untracked-files=all",
        "--",
        ".",
    ])?;
    let changed = status.split('\0').filter_map(|line| {
        let path = line.get(3..)?;
        path.strip_prefix(prefix).filter(|path| belongs(path))
    });
    let changed: Vec<&str> = changed.collect();
    if !changed.is_empty() {
        bail!(
            "not committed: {}; commit what belongs to the module, and list anything else in .gitignore",
            changed.join(", ")
        );
    }
    let listed = git(&["ls-files", "-z"])?;
    let paths = listed.split('\0').filter(|path| !path.is_empty());
    Ok(paths.map(String::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        pack(
            files
                .iter()
                .map(|(p, c)| (p.to_string(), c.to_vec()))
                .collect(),
        )
    }

    /// A package that `pack` would not make.
    fn forged(json: &str) -> Vec<u8> {
        let mut packed = GzEncoder::new(vec![], Compression::fast());
        packed.write_all(json.as_bytes()).unwrap();
        packed.finish().unwrap()
    }

    #[test]
    fn what_goes_in_comes_out() {
        let files: [(&str, &[u8]); 3] = [
            ("src/main.rs", b"fn main() {}"),
            ("Login.cvl", "é\n".as_bytes()),
            ("files/logo.png", b"\xff\x00\xfe"),
        ];
        let one = packed(&files).unwrap();
        let mut other_order = files;
        other_order.reverse();
        assert_eq!(one, packed(&other_order).unwrap(), "always the same bytes");
        let folder = tempfile::TempDir::new().unwrap();
        unpack(&one, folder.path()).unwrap();
        for (path, content) in files {
            assert_eq!(fs::read(folder.path().join(path)).unwrap(), content);
        }
    }

    #[test]
    fn no_path_leads_elsewhere() {
        let long = "a/".repeat(30) + "a";
        for path in [
            "../x",
            "/etc/x",
            "a/../../x",
            "a//b",
            "",
            ".",
            "a/.",
            ".ssh/x",
            "a/.git/x",
            "a\\b",
            "a\nb",
            "artifacts/linux-x86_64",
            "target/x",
            "a/",
            &long,
        ] {
            assert!(packed(&[(path, b"")]).is_err(), "{path:?}");
            let path = serde_json::to_string(path).unwrap();
            let outer = tempfile::TempDir::new().unwrap();
            let folder = outer.path().join("in/side");
            fs::create_dir_all(&folder).unwrap();
            let package = format!(
                r#"{{"format":1,"files":[{{"path":"ok","text":""}},{{"path":{path},"text":""}}]}}"#
            );
            assert!(unpack(&forged(&package), &folder).is_err(), "{path}");
            assert_eq!(
                fs::read_dir(&folder).unwrap().count(),
                0,
                "nothing is written"
            );
        }
    }

    #[test]
    fn odd_packages_are_refused() {
        let folder = tempfile::TempDir::new().unwrap();
        for package in [
            "",
            "[]",
            r#"{"format":2,"files":[]}"#,
            r#"{"format":1,"files":[],"more":1}"#,
            r#"{"format":1,"files":[{"path":"a","link":"/etc/passwd"}]}"#,
            r#"{"format":1,"files":[{"path":"a","text":""},{"path":"a","text":"b"}]}"#,
            r#"{"format":1,"files":[{"path":"b","text":""},{"path":"b/c","text":"b"}]}"#,
            r#"{"format":1,"files":[{"path":"c","base64":"!"}]}"#,
        ] {
            assert!(
                unpack(&forged(package), folder.path()).is_err(),
                "{package}"
            );
        }
        assert!(unpack(b"not gzip", folder.path()).is_err());
        // A few KB that unpack to very much.
        let mut bomb = GzEncoder::new(vec![], Compression::best());
        let zeros = vec![b' '; 1024 * 1024];
        for _ in 0..80 {
            bomb.write_all(&zeros).unwrap();
        }
        let bomb = bomb.finish().unwrap();
        assert!(bomb.len() < 200_000);
        let error = unpack(&bomb, folder.path()).unwrap_err().to_string();
        assert!(error.contains("too much"), "{error}");
        let many: Vec<File> = (0..MOST_FILES + 1)
            .map(|n| (format!("f{n}"), vec![]))
            .collect();
        assert!(pack(many).is_err());
    }

    #[test]
    fn links_and_uncommitted_files_do_not_go_in() {
        let top = tempfile::TempDir::new().unwrap();
        let folder = top.path().join("mod");
        fs::create_dir_all(folder.join("artifacts")).unwrap();
        for (path, text) in [
            ("Login.cvl", "x"),
            (".hidden", ""),
            ("artifacts/description.json", "{}"),
            ("artifacts/linux-x86_64", "ELF"),
        ] {
            fs::write(folder.join(path), text).unwrap();
        }
        let names = || -> Result<Vec<String>> {
            Ok(files_of(&folder)?
                .into_iter()
                .map(|(path, _)| path)
                .collect())
        };
        let wanted = ["Login.cvl", "artifacts/description.json"];
        assert_eq!(names().unwrap(), wanted);

        let git = |args: &[&str]| {
            let more = ["-c", "user.name=a", "-c", "user.email=a@example.org"];
            assert!(
                command::git(top.path(), &[&more, args].concat())
                    .unwrap()
                    .is_some()
            );
        };
        git(&["init", "--quiet"]);
        let error = names().unwrap_err().to_string();
        assert!(error.contains("not committed: Login.cvl"), "{error}");
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "x"]);
        assert_eq!(names().unwrap(), wanted);
        fs::write(folder.join("Login.cvl"), "y").unwrap();
        assert!(names().is_err());

        fs::remove_file(folder.join("Login.cvl")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", folder.join("Login.cvl")).unwrap();
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", "link"]);
        let error = names().unwrap_err().to_string();
        assert!(error.contains("not a plain file"), "{error}");
    }
}
