//! Gets new versions of modules from the repositories that an admin follows.
//!
//! The repository is hostile: whoever controls it may try to get something out of this machine, or to fill it. So nothing is
//! checked out, git runs with limits and without anybody's settings, and only `https://` is used.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_devkit::command;
use caravel_protocol::address::without_password;
use caravel_protocol::download::sha256_of;
use caravel_protocol::module::CARGO;
use caravel_protocol::module::CONFIG_FILE;
use caravel_protocol::module::{HostedModule, Stored, check_tag};
use caravel_protocol::package::{self, belongs, check_count, check_size, pack};
use caravel_protocol::release::Release;
use caravel_protocol::{complain, output, say};

use super::store::Store;
use crate::db::{By, Db, Followed, Kept, Outcome, Source};
use crate::text::bytes;

/// For each command of git.
const TIMEOUT: Duration = Duration::from_secs(300);
/// The most that git may write into one file, use as memory, and compute.
const LIMITS: [&str; 3] = ["--fsize=104857600", "--as=4294967296", "--cpu=300"];
/// The most that git may answer: all files of a module.
const MOST_ANSWER: u64 = 80 * 1024 * 1024;
/// New versions of one module at a time. An old module that was not looked at for long may have more.
const MOST_NEW: usize = 10;

/// Refuse an address that is not safe to follow.
pub fn check_address(git: &str) -> Result<()> {
    let odd = |c: char| c.is_whitespace() || c.is_control() || "'\"\\<>".contains(c);
    let host = git
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next());
    match host {
        Some(host) if !host.is_empty() && !host.starts_with('-') && !git.contains(odd) => {
            if host.contains('@') {
                bail!(
                    "the address must not hold a user or a password, as everyone who may see modules sees it"
                );
            }
            Ok(())
        }
        _ => bail!("only a repository with an https:// address can be followed"),
    }
}

/// The three numbers of a release, such as `v1.2.0`. Others, such as `v1` or `v1.0.0-rc1`, are not taken by themselves.
fn numbers(tag: &str) -> Option<[u64; 3]> {
    let parts: Vec<&str> = tag.strip_prefix('v').unwrap_or(tag).split('.').collect();
    let number = |part: &str| {
        let plain = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        part.parse().ok().filter(|_| plain)
    };
    match parts[..] {
        [a, b, c] => Some([number(a)?, number(b)?, number(c)?]),
        _ => None,
    }
}

/// The tags to get: the newest release at first, and then all that are newer than those that were here.
fn new_ones(tags: &BTreeMap<String, String>, before: &[Kept]) -> Vec<String> {
    let mut all: Vec<([u64; 3], &String)> = tags
        .keys()
        .filter_map(|tag| Some((numbers(tag)?, tag)))
        .collect();
    all.sort();
    let newest = before
        .iter()
        .filter_map(|kept| numbers(&kept.module.tag))
        .max();
    let new = match newest {
        Some(newest) => all.partition_point(|(numbers, _)| *numbers <= newest),
        None => all.len().saturating_sub(1),
    };
    let new = new.max(all.len().saturating_sub(MOST_NEW));
    all[new..].iter().map(|(_, tag)| (*tag).clone()).collect()
}

/// Git, in a folder of its own that is empty at first.
struct Git<'a> {
    folder: &'a Path,
    /// What it may speak. Always `https`, except in tests.
    protocol: &'static str,
}

impl Git<'_> {
    fn run(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let mut git = Command::new("prlimit");
        // Where a proxy is the only way out.
        let proxies = std::env::vars_os().filter(|(name, _)| {
            name.to_string_lossy()
                .to_ascii_lowercase()
                .ends_with("_proxy")
        });
        git.args(LIMITS).args(["--", "git"]).args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "fetch.fsckObjects=true",
            "-c",
            "gc.auto=0",
            "-c",
            "credential.helper=",
        ]);
        git.args(args)
            .env_clear()
            .envs(proxies)
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .env("HOME", self.folder)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", self.protocol)
            .current_dir(self.folder);
        let what = args.first().unwrap_or(&"");
        let answer = command::exchange(&mut git, input, MOST_ANSWER, TIMEOUT)
            .with_context(|| format!("git {what}"))
            .context("running git with prlimit; both must be installed")?;
        if !answer.status.success() {
            let why = output::plain(answer.stderr.trim(), 500);
            bail!("git {what} failed ({}): {why}", answer.status);
        }
        Ok(answer.stdout)
    }

    /// The commit behind each tag.
    fn tags(&self, address: &str) -> Result<BTreeMap<String, String>> {
        let listed = self.run(&["ls-remote", "--tags", "--", address], b"")?;
        let listed = String::from_utf8_lossy(&listed);
        let mut tags = BTreeMap::new();
        for line in listed.lines() {
            let Some((commit, name)) = line.split_once('\t') else {
                continue;
            };
            let Some(tag) = name.strip_prefix("refs/tags/") else {
                continue;
            };
            let is_commit =
                matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit());
            // An annotated tag is listed twice, and the second one is the commit it is on.
            let tag = tag.strip_suffix("^{}").unwrap_or(tag);
            if is_commit && check_tag(tag).is_ok() {
                tags.insert(tag.to_string(), commit.to_string());
            }
        }
        Ok(tags)
    }

    /// The files of a commit that belong to the module, read from the objects of git.
    fn files(&self, address: &str, commit: &str) -> Result<Vec<package::File>> {
        let format = match commit.len() {
            64 => "--object-format=sha256",
            _ => "--object-format=sha1",
        };
        self.run(
            &["init", "--quiet", "--bare", "--template=", format, "."],
            b"",
        )?;
        self.run(
            &[
                "fetch",
                "--quiet",
                "--depth=1",
                "--no-tags",
                "--no-recurse-submodules",
                "--",
                address,
                commit,
            ],
            b"",
        )?;
        let listed = self.run(&["ls-tree", "-r", "-z", "-l", commit], b"")?;
        let mut wanted = vec![];
        let mut size = 0;
        for line in listed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
            let line = std::str::from_utf8(line).context("a file has a name that is not UTF-8")?;
            let (about, path) = line.split_once('\t').context("git listed something odd")?;
            if !belongs(path) {
                continue;
            }
            let about: Vec<&str> = about.split_whitespace().collect();
            let [mode, "blob", object, bytes] = about[..] else {
                bail!("{path:?} is a submodule, which a module on a server cannot have");
            };
            if !mode.starts_with("100") {
                bail!("{path:?} is a link, which a module on a server cannot have");
            }
            size += bytes.parse::<u64>().context("git listed something odd")?;
            check_size(size)?;
            wanted.push((path.to_string(), object.to_string()));
        }
        check_count(wanted.len())?;
        let mut input = String::new();
        for (_, object) in &wanted {
            input += object;
            input.push('\n');
        }
        let answer = self.run(&["cat-file", "--batch"], input.as_bytes())?;
        read_objects(&answer, wanted)
    }
}

/// Take apart what `git cat-file --batch` answers: a line with the size, and the content, for each object.
fn read_objects(mut answer: &[u8], wanted: Vec<(String, String)>) -> Result<Vec<package::File>> {
    let mut files = vec![];
    for (path, object) in wanted {
        let mut next = || -> Option<Vec<u8>> {
            let end = answer.iter().position(|b| *b == b'\n')?;
            let line = std::str::from_utf8(&answer[..end]).ok()?;
            let size = line.strip_prefix(&object)?.strip_prefix(" blob ")?;
            let start = end + 1;
            let end = start.checked_add(size.parse().ok()?)?;
            let content = answer.get(start..end)?.to_vec();
            answer = answer.get(end + 1..)?;
            Some(content)
        };
        let content =
            next().with_context(|| format!("git did not give the content of {path:?}"))?;
        files.push((path, content));
    }
    Ok(files)
}

/// What a module says about itself in its `Caravel.toml`: its name, and where its binaries are.
pub fn about(files: &[package::File]) -> Result<(String, Option<String>)> {
    let read = || -> Option<(String, Option<String>)> {
        let (_, text) = files.iter().find(|(path, _)| path == CONFIG_FILE)?;
        let table: toml::Table = toml::from_str(std::str::from_utf8(text).ok()?).ok()?;
        let module = table.get("module")?;
        let text = |key: &str| Some(module.get(key)?.as_str()?.to_string());
        Some((text("name")?, text("artifacts")))
    };
    read().with_context(|| format!("its {CONFIG_FILE} has no [module] with a name"))
}

pub struct Sync<'a> {
    pub db: &'a Db,
    pub store: &'a Store,
    pub by: &'a By,
}

impl Sync<'_> {
    /// Get what is new of a module, or one version of it.
    pub fn module(&self, followed: &Followed, tag: Option<&str>) -> Result<()> {
        self.with("https", followed, tag)
    }

    fn with(&self, protocol: &'static str, followed: &Followed, tag: Option<&str>) -> Result<()> {
        let Followed {
            name, git: address, ..
        } = followed;
        let folder = tempfile::TempDir::new().context("making a temporary folder")?;
        let git = Git {
            folder: folder.path(),
            protocol,
        };
        let tags = git.tags(address)?;
        let before = self.db.modules(Some(name))?;
        for kept in &before {
            let tag = &kept.module.tag;
            let Some(source) = kept.source.as_ref().filter(|s| s.git == *address) else {
                continue;
            };
            if (tags.get(tag)).is_some_and(|commit| *commit != source.commit) {
                complain!(
                    "{} {name}: the tag {tag} has moved to another commit since; the server keeps what it has",
                    output::warning()
                );
            }
        }
        let new = match tag {
            Some(tag) if tags.contains_key(tag) => vec![tag.to_string()],
            Some(tag) => bail!("{address} has no tag {tag}"),
            None => new_ones(&tags, &before),
        };
        if new.is_empty() {
            match before
                .iter()
                .find(|kept| numbers(&kept.module.tag).is_some())
            {
                Some(_) => say!("unchanged: {name}"),
                None => say!("{name}: {address} has no release yet, which is a tag such as v1.0.0"),
            }
        }
        // One that cannot be had must not keep the later ones away.
        let mut failed = vec![];
        for tag in new {
            if let Err(e) = self.get(protocol, name, address, &tag, &tags[&tag]) {
                failed.push(format!("{tag}: {e:#}"));
            }
        }
        if !failed.is_empty() {
            bail!("{}", failed.join("; "));
        }
        Ok(())
    }

    fn get(
        &self,
        protocol: &'static str,
        name: &str,
        address: &str,
        tag: &str,
        commit: &str,
    ) -> Result<()> {
        // One for each version, as nothing of another one should be in the way.
        let folder = tempfile::TempDir::new().context("making a temporary folder")?;
        let repository = folder.path().join("git");
        let downloads = folder.path().join("downloads");
        fs::create_dir(&repository)?;
        fs::create_dir(&downloads)?;
        let git = Git {
            folder: &repository,
            protocol,
        };
        let files = git.files(address, commit)?;
        let (own_name, place) = about(&files)?;
        if own_name != name {
            bail!(
                "this repository is the module {}",
                output::plain(&own_name, 64)
            );
        }
        let in_rust = files.iter().any(|(path, _)| path == CARGO);
        let code = pack(files)?;
        let mut new = HostedModule {
            name: name.into(),
            tag: tag.into(),
            code: stored(&mut code.as_slice())?,
            artifacts: BTreeMap::new(),
        };
        let mut from: Box<dyn Read> = Box::new(Cursor::new(code));
        if in_rust {
            if (place.as_ref()).is_some_and(|place| !place.starts_with("https://"))
                && protocol == "https"
            {
                bail!(
                    "its binaries are not at an https:// address, so the server does not get them"
                );
            }
            let release = Release::of(Some(own_name), place, address, Some(tag))?;
            for (system, sha256) in release.list()? {
                // A folder for each, as the limit counts all that is in there.
                let own = downloads.join(format!("{}", new.artifacts.len()));
                fs::create_dir(&own)?;
                let path = own.join("binary");
                release.get_binary(&system, self.store.most_each, &path)?;
                let found = sha256_of(&path)?;
                if found != sha256 {
                    bail!("the binary for {system} is not the one in the list of the release");
                }
                let size = fs::metadata(&path)?.len();
                new.artifacts.insert(system, Stored { sha256, size });
                // Checks the number of systems too, before the next one is downloaded.
                new.check(self.store.most_each)?;
                from = Box::new(from.chain(File::open(path)?));
            }
        }
        let source = Source {
            git: address.into(),
            commit: commit.into(),
        };
        match self
            .store
            .add(self.db, self.by, &new, Some(&source), &mut from)?
        {
            Outcome::New => {
                say!("new: {new} ({})", describe(&new));
                Ok(())
            }
            Outcome::Same => {
                say!("unchanged: {new}");
                Ok(())
            }
            Outcome::No(_, why) => bail!(why),
        }
    }

    /// The same for all of these. One that does not work does not keep the others from being looked at. Returns
    /// whether all of them worked.
    pub fn all(&self, followed: &[Followed], tag: Option<&str>) -> Result<bool> {
        let mut good = true;
        for one in followed {
            let error = self.module(one, tag).err().map(|e| {
                let why = without_password(&format!("{e:#}"), &one.git);
                output::plain(&why, 500)
            });
            if let Some(why) = &error {
                complain!("{} {}: {why}", output::error(), one.name);
                good = false;
            }
            self.db.module_checked(&one.name, error.as_deref())?;
        }
        Ok(good)
    }
}

fn stored(from: &mut &[u8]) -> Result<Stored> {
    let size = from.len() as u64;
    let sha256 = caravel_protocol::download::sha256_from(from)?;
    Ok(Stored { sha256, size })
}

/// Such as `linux-aarch64 and linux-x86_64, 4.2 MB`.
pub fn describe(module: &HostedModule) -> String {
    let systems: Vec<&str> = module.artifacts.keys().map(String::as_str).collect();
    match systems[..] {
        [] => bytes(module.size()),
        _ => format!("{}, {}", systems.join(" and "), bytes(module.size())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn only_plain_https_addresses() {
        for good in [
            "https://github.com/you/caravel-web",
            "https://git.example.org:8443/web.git",
        ] {
            check_address(good).unwrap();
        }
        for bad in [
            "http://github.com/a/b",
            "ssh://git@github.com/a/b",
            "git@github.com:a/b",
            "/srv/git/web",
            "file:///etc",
            "ext::sh -c id",
            "https://",
            "https:///etc",
            "https://me:pw@example.org/a",
            "https://a b/c",
            "--upload-pack=id",
            "https://-oProxyCommand=id/x",
        ] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn which_versions_are_new() {
        let tags = |all: &[&str]| -> BTreeMap<String, String> {
            all.iter()
                .map(|t| (t.to_string(), "a".repeat(40)))
                .collect()
        };
        let many = tags(&["v1.9.0", "v1.10.0", "v1", "v2.0.0-rc1", "latest", "v0.1.0"]);
        assert_eq!(
            new_ones(&many, &[]),
            ["v1.10.0"],
            "only the newest at first"
        );
        assert!(new_ones(&tags(&["main"]), &[]).is_empty());
        let had = |tag: &str| Kept {
            number: 1,
            module: HostedModule {
                name: "web".into(),
                tag: tag.into(),
                code: Stored {
                    sha256: "a".repeat(64),
                    size: 1,
                },
                artifacts: BTreeMap::new(),
            },
            published_at: time::OffsetDateTime::UNIX_EPOCH,
            published_by: "x".into(),
            source: None,
            fetched_at: None,
            removed_at: None,
        };
        assert_eq!(new_ones(&many, &[had("v0.1.0")]), ["v1.9.0", "v1.10.0"]);
        assert!(new_ones(&many, &[had("v1.10.0"), had("v0.1.0")]).is_empty());
        let names: Vec<String> = (0..30).map(|n| format!("v1.{n}.0")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let new = new_ones(&tags(&names), &[had("v1.0.0")]);
        assert_eq!((new.len(), new[9].as_str()), (10, "v1.29.0"));
    }

    struct World {
        dir: tempfile::TempDir,
        db: Db,
        store: Store,
    }

    impl World {
        fn new() -> Self {
            output::silence();
            let dir = tempfile::TempDir::new().unwrap();
            let state = dir.path().join("data");
            fs::create_dir(&state).unwrap();
            let settings = format!("names = [\"a\"]\nstate_dir = {state:?}\n");
            let settings = Settings::parse(&settings).unwrap();
            let db = Db::open(&settings.database(), true).unwrap();
            let store = Store::new(&settings);
            store.prepare(&db).unwrap();
            fs::create_dir(dir.path().join("web")).unwrap();
            let world = Self { dir, db, store };
            world.git(&["init", "--quiet"]);
            world.write("Caravel.toml", "[module]\nname = \"web\"\n");
            world.write("Login.cvl", "x");
            world
        }

        fn git(&self, args: &[&str]) {
            let more = ["-c", "user.name=a", "-c", "user.email=a@example.org"];
            let done = command::git(&self.dir.path().join("web"), &[&more, args].concat());
            assert!(done.unwrap().is_some(), "{args:?}");
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.dir.path().join("web").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn release(&self, tag: &str) {
            self.git(&["add", "--all"]);
            self.git(&["commit", "--quiet", "--allow-empty", "-m", tag]);
            self.git(&["tag", "--force", tag]);
        }

        fn sync(&self, tag: Option<&str>) -> Result<()> {
            let by = By {
                who: "anne".into(),
                way: "command line".into(),
            };
            let followed = Followed {
                name: "web".into(),
                git: format!("file://{}", self.dir.path().join("web").display()),
                checked_at: None,
                error: None,
            };
            let sync = Sync {
                db: &self.db,
                store: &self.store,
                by: &by,
            };
            sync.with("file", &followed, tag)
        }

        fn fails(&self, tag: &str, text: &str) {
            self.release(tag);
            let error = format!("{:#}", self.sync(Some(tag)).unwrap_err());
            assert!(error.contains(text), "{error}");
            assert!(self.db.module("web", tag).unwrap().is_none());
        }

        fn tags(&self) -> Vec<String> {
            let all = self.db.modules(Some("web")).unwrap();
            all.into_iter().map(|kept| kept.module.tag).collect()
        }
    }

    #[test]
    fn new_releases_are_taken_over_as_they_are() {
        let world = World::new();
        world.sync(None).unwrap();
        assert!(world.tags().is_empty(), "no release yet");
        world.release("v0.9.0");
        world.release("v1.0.0");
        world.sync(None).unwrap();
        assert_eq!(world.tags(), ["v1.0.0"]);
        world.write("Login.cvl", "y");
        world.release("v1.1.0");
        world.sync(None).unwrap();
        world.sync(None).unwrap();
        assert_eq!(world.tags(), ["v1.1.0", "v1.0.0"]);

        // It is the same package that `caravel module publish` makes.
        let kept = world.db.module("web", "v1.1.0").unwrap().unwrap();
        let own = package::version("web", "v1.1.0", &world.dir.path().join("web")).unwrap();
        assert_eq!(own.module, kept.module);
        assert!(world.store.verify(&world.db).unwrap().is_empty());

        // A tag that moves changes nothing here.
        world.write("Login.cvl", "z");
        world.release("v1.1.0");
        world.sync(None).unwrap();
        assert_eq!(
            world.db.module("web", "v1.1.0").unwrap().unwrap().module,
            kept.module
        );
        let error = world.sync(Some("v1.1.0")).unwrap_err();
        assert!(format!("{error:#}").contains("never replaced"));
        // An older one only comes when it is named.
        world.sync(Some("v0.9.0")).unwrap();
        assert_eq!(world.tags().len(), 3);
    }

    #[test]
    fn a_bad_release_does_not_keep_later_ones_away() {
        let world = World::new();
        world.release("v1.0.0");
        world.sync(None).unwrap();
        world.write("Caravel.toml", "");
        world.release("v1.1.0");
        world.write("Caravel.toml", "[module]\nname = \"web\"\n");
        world.release("v1.2.0");
        let error = format!("{:#}", world.sync(None).unwrap_err());
        assert!(
            error.starts_with("v1.1.0: ") && !error.contains("v1.2.0"),
            "{error}"
        );
        assert_eq!(world.tags(), ["v1.2.0", "v1.0.0"]);
    }

    #[test]
    fn a_hostile_repository_gets_nothing() {
        let world = World::new();
        let web = world.dir.path().join("web");
        // Settings, hooks and filters of the repository do not count.
        world.write(".gitattributes", "* filter=bad\n");
        world.git(&["config", "filter.bad.smudge", "touch /tmp/caravel-was-here"]);
        std::os::unix::fs::symlink("/etc/passwd", web.join("data.cvl")).unwrap();
        world.fails("v1.0.0", "is a link");
        fs::remove_file(web.join("data.cvl")).unwrap();

        world.write("Caravel.toml", "[module]\nname = \"other\"\n");
        world.fails("v1.0.1", "this repository is the module other");
        world.write("Caravel.toml", "");
        world.fails("v1.0.2", "has no [module]");
        world.write("Caravel.toml", "[module]\nname = \"web\"\n");
        fs::write(web.join("large"), vec![0; 65 * 1024 * 1024]).unwrap();
        world.fails("v1.0.3", "can take 64 MB");
        fs::remove_file(web.join("large")).unwrap();
        world.release("v1.0.4");
        world.sync(Some("v1.0.4")).unwrap();
        assert!(!Path::new("/tmp/caravel-was-here").exists());
    }

    #[test]
    fn binaries_must_be_those_of_the_release() {
        let world = World::new();
        let place = world.dir.path().join("releases");
        let artifacts = format!("{}/{{tag}}/{{file}}", place.display());
        let config = format!("[module]\nname = \"web\"\nartifacts = {artifacts:?}\n");
        world.write("Caravel.toml", &config);
        world.write("Cargo.toml", "");
        let put = |tag: &str, listed: &[u8]| {
            let folder = place.join(tag);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("web-linux-x86_64"), "ELF").unwrap();
            let sha256 = caravel_protocol::download::sha256_from(listed).unwrap();
            let line = format!("{sha256}  web-linux-x86_64\n");
            fs::write(folder.join("web-SHA256SUMS"), line).unwrap();
        };
        put("v1.0.0", b"another");
        world.fails("v1.0.0", "not the one in the list");
        put("v1.0.1", b"ELF");
        world.release("v1.0.1");
        world.sync(Some("v1.0.1")).unwrap();
        let kept = world.db.module("web", "v1.0.1").unwrap().unwrap().module;
        assert_eq!(kept.artifacts["linux-x86_64"].size, 3);
        world.fails("v1.0.2", "SHA256SUMS");
        // For real, a path on this machine is refused: it could be any file.
        let error = world.get_with_https().unwrap_err();
        assert!(format!("{error:#}").contains("https"), "{error:#}");
    }

    impl World {
        /// The protocol that is really used refuses the repository itself.
        fn get_with_https(&self) -> Result<()> {
            let folder = self.dir.path().join("empty");
            fs::create_dir(&folder)?;
            let git = Git {
                folder: &folder,
                protocol: "https",
            };
            let address = format!("file://{}", self.dir.path().join("web").display());
            git.tags(&address).map(drop).context("https only")
        }
    }
}
