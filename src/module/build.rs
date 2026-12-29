//! `caravel module build`, for the part of a module that is in Rust.
//!
//! The binaries for Linux are linked against nothing but the kernel (musl), so that one works on
//! every distribution. `rust-lld`, which comes with Rust, can link them for any processor, also on a
//! Mac.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    let before = Compiled::read(base)
        .map(|c| c.artifacts)
        .unwrap_or_default();
    let in_git = [base.join("Cargo.lock"), base.join(FOLDER).join(DESCRIPTION)];
    let old = in_git.clone().map(|path| fs::read(path).ok());
    wanted.extend((before.keys()).filter_map(|name| Some(System::named(name)?.name())));

    // Compiling can write Cargo.lock.
    let source = source_hash(base, false)?;
    let mut compiled = BTreeMap::new();
    for system in wanted.into_iter().filter_map(System::named) {
        if system == System::MacArm && here != System::MacArm {
            if more.contains(&system) {
                bail!("only a Mac can build for {}", system.name());
            }
            say!("left out {}, as only a Mac can build for it", system.name());
            continue;
        }
        compiled.insert(system.name(), compile(base, system)?);
    }

    if source != source_hash(base, false)? {
        bail!("the code changed while it was being compiled; run this again");
    }
    let source = source_hash(base, true)?;
    let own = compiled.get(here.name()).context("nothing was built")?;
    let description = program::describe(own)?;
    // Whatever is wrong with it must come up before anything is replaced.
    for resource in &description.resources {
        RustResource::read(module, resource.clone())?;
    }
    let folder = base.join(FOLDER);
    fs::create_dir_all(&folder).with_context(|| format!("creating {}", shown(&folder)))?;
    let mut artifacts = BTreeMap::new();
    for (system, from) in &compiled {
        let content = fs::read(from).with_context(|| format!("reading {}", from.display()))?;
        let to = folder.join(system);
        let hash = sha256_hex(&content);
        let same = fs::read(&to).is_ok_and(|old| old == content);
        output::write_file(&to, &content, 0o755)?;
        let size = content.len() as f64 / 1e6;
        match same {
            true => say!("unchanged: {}", shown(&to)),
            false => say!("built {} ({size:.1} MB)", shown(&to)),
        }
        artifacts.insert(system.to_string(), hash);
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
    Compiled { source, artifacts }.write(base)?;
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
    let mut cargo = Command::new("cargo");
    cargo
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        // For what is read below.
        .env("CARGO_TERM_COLOR", "never")
        .args(["test", "--manifest-path"])
        .arg(base.join(CARGO))
        .stdin(Stdio::null())
        // It says what it compiles, and what is wrong with that.
        .stderr(Stdio::inherit());
    let output = match cargo.output() {
        Err(e) if e.kind() == ErrorKind::NotFound => bail!(NO_RUST),
        output => output.context("running cargo")?,
    };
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

/// Run cargo, and return the program that it made.
fn compile(base: &Path, system: System) -> Result<PathBuf> {
    let target = system.target();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut rustc = Command::new("rustc");
    rustc
        .env("PATH", &path)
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

    let mut cargo = Command::new("cargo");
    cargo
        .env("PATH", &path)
        .args(["build", "--release", "--target", target])
        .args(["--message-format", "json-render-diagnostics"])
        .arg("--manifest-path")
        .arg(base.join(CARGO));
    if target.ends_with("-musl") {
        let name = target.to_uppercase().replace('-', "_");
        cargo.env(format!("CARGO_TARGET_{name}_LINKER"), "rust-lld");
    }
    let messages = command::watch(&mut cargo).context("the code in Rust does not compile")?;
    let messages = String::from_utf8_lossy(&messages);
    let mut messages = messages
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let program = messages.find_map(|m| m["executable"].as_str().map(PathBuf::from));
    program.with_context(|| format!("{CARGO} makes no program; it needs a src/main.rs"))
}
