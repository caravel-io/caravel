//! `caravel module build`, for the part of a module that is in Rust.
//!
//! The binaries for Linux are linked against nothing but the kernel (musl), so that one works on
//! every distribution. `rust-lld`, which comes with Rust, can link them for any processor, also on a
//! Mac.
//!
//! Cargo goes by the time of files. It takes a file that changed but has an older time, such as one that `rsync -a` or `cp -p`
//! wrote, for the one that it compiled before, and then returns an old program. So what cargo did not compile just now only
//! counts if it is the program that was noted for the same code; see [`Code`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::module::{CARGO, DESCRIPTION, FOLDER};
use caravel_protocol::release::{file_name, sums_name};
use clap::ValueEnum;
use serde_json::Value;

use super::program::{self, Built, Compiled, RustResource, source_hash};
use crate::command;
use crate::output::{self, Color, shown};
use crate::resource::common::sha256_hex;

/// A kind of system that a binary can be built for.
#[derive(ValueEnum, Clone, Copy, PartialEq)]
pub enum System {
    #[value(name = "linux-x86_64")]
    LinuxX86,
    #[value(name = "linux-aarch64")]
    LinuxArm,
    #[value(name = "macos-aarch64")]
    MacArm,
}

impl System {
    fn name(self) -> &'static str {
        match self {
            Self::LinuxX86 => "linux-x86_64",
            Self::LinuxArm => "linux-aarch64",
            Self::MacArm => "macos-aarch64",
        }
    }

    /// What Rust calls it.
    fn target(self) -> &'static str {
        match self {
            Self::LinuxX86 => "x86_64-unknown-linux-musl",
            Self::LinuxArm => "aarch64-unknown-linux-musl",
            Self::MacArm => "aarch64-apple-darwin",
        }
    }

    /// Linux on a processor like the one here.
    pub fn linux() -> Result<Self> {
        let name = format!("linux-{}", std::env::consts::ARCH);
        Self::named(&name).with_context(|| format!("modules cannot run on {name}"))
    }

    fn named(name: &str) -> Option<Self> {
        (Self::value_variants().iter().copied()).find(|s| s.name() == name)
    }
}

/// The systems that every release has a binary for.
pub const RELEASED: [System; 2] = [System::LinuxX86, System::LinuxArm];

/// Compile the program of the module in `base` for this system, for those it has one for already,
/// and for `more`. Then write down what its resources are. Returns the files for git that changed.
pub fn build(module: &str, base: &Path, more: &[System]) -> Result<Vec<PathBuf>> {
    if !base.join(CARGO).is_file() {
        if !more.is_empty() {
            bail!("{module} has no code in Rust, so it works on every system as it is");
        }
        return Ok(vec![]);
    }
    let here = program::system();
    let here = System::named(&here).with_context(|| format!("modules cannot run on {here}"))?;
    let mut wanted = BTreeSet::from([here.name()]);
    wanted.extend(more.iter().map(|s| s.name()));
    let noted = Compiled::read(base);
    let before = noted.as_ref().map(|c| c.artifacts.clone());
    let before = before.unwrap_or_default();
    let in_git = [base.join("Cargo.lock"), base.join(FOLDER).join(DESCRIPTION)];
    let old = in_git.clone().map(|path| fs::read(path).ok());
    wanted.extend((before.keys()).filter_map(|name| Some(System::named(name)?.name())));

    let wanted: Vec<System> = wanted.into_iter().filter_map(System::named).collect();
    let code = Code::open(base, &wanted)?;
    // Compiling can write Cargo.lock.
    let source = source_hash(base, false)?;
    let whole = source_hash(base, true)?;
    let noted = noted.filter(|c| c.source == whole);
    let mut compiled = BTreeMap::new();
    for system in wanted {
        if system == System::MacArm && here != System::MacArm {
            if more.contains(&system) {
                bail!("only a Mac can build for {}", system.name());
            }
            say!("left out {}, as only a Mac can build for it", system.name());
            continue;
        }
        compiled.insert(system.name(), code.compile(system, noted.as_ref())?);
    }

    if source != source_hash(base, false)? {
        bail!("the code changed while it was being compiled; run this again");
    }
    let source = source_hash(base, true)?;
    let own = compiled.get(here.name()).context("nothing was built")?;
    let description = program::describe(&own.path)?;
    // Whatever is wrong with it must come up before anything is replaced.
    for resource in &description.resources {
        RustResource::read(module, resource.clone())?;
    }
    let folder = base.join(FOLDER);
    fs::create_dir_all(&folder).with_context(|| format!("creating {}", shown(&folder)))?;
    let (mut artifacts, mut files) = (BTreeMap::new(), BTreeMap::new());
    for (system, made) in compiled {
        let content = made.content;
        let to = folder.join(system);
        let same = fs::read(&to).is_ok_and(|old| old == content);
        output::write_file(&to, &content, 0o755)?;
        let size = content.len() as f64 / 1e6;
        match same {
            true => say!("unchanged: {}", shown(&to)),
            false => say!("built {} ({size:.1} MB)", shown(&to)),
        }
        artifacts.insert(system.to_string(), made.sha256);
        files.extend(made.files.map(|hash| (system.to_string(), hash)));
    }
    for old in before.keys().filter(|name| !artifacts.contains_key(*name)) {
        let _ = fs::remove_file(folder.join(old));
    }
    let built = Built {
        source: source.clone(),
        description,
    };
    built.write(base)?;
    // Last, as the binaries count for nothing without it.
    let compiled = Compiled {
        source,
        artifacts,
        files,
    };
    compiled.write(base)?;
    let changed = in_git.into_iter().zip(old);
    let changed = changed.filter(|(path, old)| fs::read(path).ok() != *old);
    Ok(changed.map(|(path, _)| path).collect())
}

/// Write the files that a release consists of: the binaries for `systems`, which were just built, and
/// their hashes.
pub fn release(module: &str, base: &Path, systems: &[System]) -> Result<()> {
    let artifacts = Compiled::read(base).context("nothing was built")?.artifacts;
    let folder = base.join(FOLDER);
    let release = folder.join("release");
    // Nothing of an earlier version may end up in this one.
    match fs::remove_dir_all(&release) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            return Err(e).with_context(|| format!("removing {}", shown(&release)));
        }
        _ => {}
    }
    fs::create_dir(&release).with_context(|| format!("creating {}", shown(&release)))?;
    let names: BTreeSet<&str> = systems.iter().map(|s| s.name()).collect();
    let mut sums = String::new();
    for system in names {
        let sha256 = artifacts
            .get(system)
            .with_context(|| format!("there is no binary for {system}"))?;
        let file = file_name(module, system);
        let to = release.join(&file);
        fs::copy(folder.join(system), &to).with_context(|| format!("writing {}", shown(&to)))?;
        sums += &format!("{sha256}  {file}\n");
        say!("wrote {}", shown(&to));
    }
    let to = release.join(sums_name(module));
    output::write_file(&to, sums.as_bytes(), 0o644)?;
    say!("wrote {}", shown(&to));
    Ok(())
}

const NO_RUST: &str = "this module has code in Rust, and there is no Rust here to compile it; install it from \
     https://rustup.rs, and open a new shell";

/// Run the tests that the author of a module wrote in Rust, on this computer.
pub fn test(name: &str, base: &Path) -> Result<()> {
    let here = System::named(&program::system());
    let code = Code::open(base, here.as_slice())?;
    // Nothing notes what the tests were made from, and the containers that follow take longer than compiling them.
    code.forget(&[])?;
    let mut cargo = cargo();
    cargo
        // For what is read below.
        .env("CARGO_TERM_COLOR", "never")
        .args(["test", "--manifest-path"])
        .arg(base.join(CARGO))
        .stdin(Stdio::null())
        // It says what it compiles, and what is wrong with that.
        .stderr(Stdio::inherit());
    let output = cargo.output().context("running cargo")?;
    let said = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        output::data(&output.stdout)?;
        bail!("the tests in Rust failed, so the examples were not applied");
    }
    let what = match count(&said) {
        Some(0) => {
            say!("{name} has no tests in Rust");
            return Ok(());
        }
        Some(1) => "1 test in Rust".into(),
        Some(n) => format!("{n} tests in Rust"),
        None => "the tests in Rust".to_string(),
    };
    output::step(Color::Green, "passed", &what);
    Ok(())
}

/// How many tests passed, by what each program with tests says at its end. One without the usual harness says nothing.
fn count(said: &str) -> Option<u64> {
    let results = said.lines().filter_map(|line| {
        let (passed, _) = line
            .strip_prefix("test result: ok. ")?
            .split_once(" passed")?;
        passed.parse::<u64>().ok()
    });
    results.reduce(|a, b| a + b)
}

fn cargo() -> Command {
    let mut cargo = Command::new("cargo");
    cargo.env("PATH", std::env::var_os("PATH").unwrap_or_default());
    cargo
}

/// A program that cargo made.
struct Made {
    path: PathBuf,
    content: Vec<u8>,
    sha256: String,
    /// SHA-256 of all files that it was made from, also those that `source_hash` does not know, such as one from
    /// `include_str!("../x")`. `None` if nobody can tell, as a build script can read anything.
    files: Option<String>,
    /// Whether cargo had a part of it already.
    reused: bool,
}

/// The code of a module, and the packages that it has by a path. Cargo never looks for changes in any others.
struct Code<'a> {
    base: &'a Path,
    packages: Vec<String>,
    /// Nobody else with Caravel may compile in the same target folder until what was made there has been copied.
    _lock: File,
}

impl<'a> Code<'a> {
    fn open(base: &'a Path, systems: &[System]) -> Result<Self> {
        if let Err(e) = cargo().arg("--version").output()
            && e.kind() == ErrorKind::NotFound
        {
            bail!(NO_RUST);
        }
        let mut metadata = cargo();
        metadata
            .args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(base.join(CARGO));
        for system in systems {
            metadata.args(["--filter-platform", system.target()]);
        }
        let found = command::watch(&mut metadata).context("the code in Rust does not compile")?;
        let found: Value = serde_json::from_slice(&found).context("reading what cargo says")?;
        let target = found["target_directory"].as_str();
        let target = Path::new(target.context("cargo names no target folder")?);
        let packages = found["packages"].as_array().into_iter().flatten();
        let packages = packages.filter(|package| package["source"].is_null());
        let packages = packages.filter_map(|package| Some(package["id"].as_str()?.to_string()));
        Ok(Self {
            base,
            packages: packages.collect(),
            _lock: lock(target)?,
        })
    }

    /// Delete what cargo made from this code, with the options of the build that it is about.
    fn forget(&self, options: &[&str]) -> Result<()> {
        let mut clean = cargo();
        clean.args(["clean", "--quiet"]).args(options);
        clean.arg("--manifest-path").arg(self.base.join(CARGO));
        for package in &self.packages {
            clean.args(["--package", package]);
        }
        command::watch(&mut clean).context("deleting what was compiled before")?;
        Ok(())
    }

    /// The program for a system, made from the code as it is now. `noted` is what was compiled from the same code before.
    fn compile(&self, system: System, noted: Option<&Compiled>) -> Result<Made> {
        let target = system.target();
        let mut rustc = Command::new("rustc");
        rustc
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .args(["--print", "target-libdir", "--target", target]);
        let library = match rustc.output() {
            Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_string(),
            Err(e) if e.kind() == ErrorKind::NotFound => bail!(NO_RUST),
            Err(e) => return Err(e).context("running rustc"),
        };
        if !Path::new(&library).is_dir() {
            bail!(
                "Rust cannot compile for {} yet; run `rustup target add {target}`",
                system.name()
            );
        }

        let name = system.name();
        let before = noted.and_then(|n| Some((n.artifacts.get(name)?, n.files.get(name)?)));
        if let Some((sha256, files)) = before {
            // One that fails may do so because a package is older than what uses it.
            if let Ok(made) = self.cargo_build(target)
                && made.sha256 == *sha256
                && made.files.as_ref() == Some(files)
            {
                return Ok(made);
            }
            if command::interrupted() {
                bail!("interrupted");
            }
        }
        self.forget(&["--release", "--target", target])?;
        let made = self.cargo_build(target)?;
        if made.reused {
            bail!("something else compiled the same code at the same time; run this again");
        }
        Ok(made)
    }

    fn cargo_build(&self, target: &str) -> Result<Made> {
        let mut cargo = cargo();
        cargo
            .args(["build", "--release", "--target", target])
            .args(["--message-format", "json-render-diagnostics"])
            .arg("--manifest-path")
            .arg(self.base.join(CARGO));
        if target.ends_with("-musl") {
            let name = target.to_uppercase().replace('-', "_");
            cargo.env(format!("CARGO_TARGET_{name}_LINKER"), "rust-lld");
        }
        let messages = command::watch(&mut cargo).context("the code in Rust does not compile")?;
        let messages = String::from_utf8_lossy(&messages);
        let messages = messages.lines().map(serde_json::from_str::<Value>);
        let messages: Vec<Value> = messages.filter_map(Result::ok).collect();
        let path = messages.iter().find_map(|m| m["executable"].as_str());
        let path =
            path.with_context(|| format!("{CARGO} makes no program; it needs a src/main.rs"))?;
        let path = PathBuf::from(path);
        let content = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let ours = |m: &&Value| (self.packages.iter()).any(|id| m["package_id"] == id.as_str());
        let mut ours = messages.iter().filter(ours);
        let scripted = (ours.clone()).any(|m| m["reason"] == "build-script-executed");
        Ok(Made {
            sha256: sha256_hex(&content),
            files: files_hash(&path).filter(|_| !scripted),
            reused: ours.any(|m| m["fresh"] == true),
            path,
            content,
        })
    }
}

/// SHA-256 of the files that cargo says it made a program from, if all of them can be read. They are in a file beside the program:
/// its path, a colon, and theirs, with a backslash before each space in them.
fn files_hash(program: &Path) -> Option<String> {
    let list = fs::read_to_string(program.with_extension("d")).ok()?;
    let program = program.to_str()?.replace(' ', "\\ ");
    let files = list.lines().next()?.strip_prefix(&program)?;
    let files = files.strip_prefix(':')?.replace("\\ ", "\0");
    let mut all = String::new();
    for file in files.split_whitespace() {
        let file = file.replace('\0', " ");
        all += &format!("{} {file}\n", sha256_hex(&fs::read(&file).ok()?));
    }
    Some(sha256_hex(all.as_bytes()))
}

fn lock(target: &Path) -> Result<File> {
    let context = || format!("opening {}", target.display());
    fs::create_dir_all(target).with_context(context)?;
    let folder = File::open(target).with_context(context)?;
    let mut waiting = false;
    loop {
        match folder.try_lock() {
            Ok(()) => return Ok(folder),
            Err(TryLockError::WouldBlock) if !waiting => {
                complain!("waiting for another build in {}", shown(target));
                waiting = true;
            }
            Err(TryLockError::WouldBlock) => command::pause(Duration::from_millis(100))?,
            Err(TryLockError::Error(e)) => return Err(e).context("locking the target folder"),
        }
    }
}
