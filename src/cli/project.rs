//! `caravel project`: start a code directory and check code without running it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;

use super::FactsDir;
use crate::command;
use crate::engine::{self, Options};
use crate::output;
use crate::project::{CONFIG_FILE, EXTENSION, Project};
use crate::secrets;
use crate::template;

/// The usual extension for templates.
const TEMPLATE: &str = "tmpl";

#[derive(Subcommand)]
pub enum Command {
    /// Create Caravel.toml, init.cvl and a data directory
    Init {
        /// Where to create them
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Check code for mistakes without looking at or changing the system
    #[command(
        long_about = "Check code for mistakes without looking at or changing the system.

Every .cvl and .tmpl file must parse. The entrypoint is then run with each
declaration's parameters checked and nothing applied. Only the branches this
machine's facts lead to are run, or those of another host with --facts. Resource
properties such as `owner` are nil.
Values still waiting to be encrypted and an outdated secrets.lock are errors too."
    )]
    Validate {
        /// A .cvl manifest, or a Caravel code directory
        path: PathBuf,
        /// Only check syntax and secrets, without running the entrypoint. The result is
        /// then the same on every machine
        #[arg(long)]
        no_run: bool,
        /// Check as if on the host whose facts are in this file, made there with
        /// `caravel facts --output json`. It holds custom facts too, so --facts-dir is not
        /// used
        #[arg(long = "facts", value_name = "FILE", conflicts_with = "no_run")]
        facts_file: Option<PathBuf>,
        #[command(flatten)]
        facts: FactsDir,
    },
    /// Have git refuse commits with unencrypted secrets or code that does not parse
    #[command(
        long_about = "Have git refuse commits with unencrypted secrets or code that does not parse.

Adds a pre-commit hook that runs `caravel project validate --no-run`. Git does not share
hooks, so everyone who commits runs this once in their own clone. An existing hook is
never changed."
    )]
    InstallHook {
        /// The Caravel code directory, in a git repository
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::Init { dir } => init(&dir),
        Command::Validate {
            path,
            no_run,
            facts_file,
            facts,
        } => validate(&path, no_run, facts_file, facts.facts_dirs),
        Command::InstallHook { dir } => install_hook(&dir),
    }
}

fn init(dir: &Path) -> Result<bool> {
    let files = [
        (
            CONFIG_FILE.to_string(),
            format!(
                "entrypoint = \"init.{EXTENSION}\"\ncaravel = \">={}.{}\"\n",
                env!("CARGO_PKG_VERSION_MAJOR"),
                env!("CARGO_PKG_VERSION_MINOR")
            ),
        ),
        (
            format!("init.{EXTENSION}"),
            "-- Preview with: caravel apply . --check --diff\n\
             local data = require(\"data/common\")\n\n\
             -- Copied as it is.\n\
             caravel.core.File{\n  path = \"/tmp/caravel-motd\",\n  \
             source = \"files/motd\",\n}\n\n\
             -- Filled in from vars.\n\
             caravel.core.File{\n  path = \"/tmp/caravel-hello\",\n  \
             template = \"templates/hello.tmpl\",\n  vars = { greeting = data.greeting },\n}\n"
                .to_string(),
        ),
        (
            "files/motd".to_string(),
            "This server is managed by Caravel.\n".to_string(),
        ),
        (
            format!("templates/hello.{TEMPLATE}"),
            "<%= greeting %> from <%= facts.network.hostname %>\n".to_string(),
        ),
        (
            format!("data/common.{EXTENSION}"),
            "-- Values every host shares. A file named data/<hostname>.cvl is for one host.\n\
             return {\n  greeting = \"ahoy\",\n}\n"
                .to_string(),
        ),
    ];
    // Check both before writing either.
    for (name, _) in &files {
        if dir.join(name).exists() {
            bail!("{} already exists", dir.join(name).display());
        }
    }
    let attributes = (
        ".gitattributes".to_string(),
        format!("# Highlight Caravel's files on GitHub.\n*.{EXTENSION} linguist-language=Luau\n"),
    );
    // In a repository that has one already, it is left alone.
    let attributes = Some(attributes).filter(|(name, _)| !dir.join(name).exists());
    for (name, contents) in files.into_iter().chain(attributes) {
        let path = dir.join(name);
        let parent = path.parent().unwrap_or(dir);
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        fs::File::create_new(&path)
            .and_then(|mut f| f.write_all(contents.as_bytes()))
            .with_context(|| format!("writing {}", path.display()))?;
        say!("created {}", path.display());
    }
    Ok(true)
}

/// Run git in `dir` and return what it prints, or `None` if it fails.
fn git(dir: &Path, args: &[&str]) -> Result<Option<String>> {
    let output = command::run(
        Process::new("git").arg("-C").arg(dir).args(args),
        Some(Duration::from_secs(30)),
    )?;
    Ok(output.status.success().then_some(output.stdout))
}

/// The pre-commit hook for the project at `prefix` in its repository: empty, or a path
/// ending in `/`.
fn hook(prefix: &str) -> String {
    let quote = |path: String| format!("'{}'", path.replace('\'', r"'\''"));
    let files = [
        format!("*.{EXTENSION}"),
        format!("*.{TEMPLATE}"),
        CONFIG_FILE.to_string(),
        secrets::LOCK_FILE.to_string(),
    ]
    .map(|name| quote(format!("{prefix}{name}")))
    .join(" ");
    let project = quote(format!("./{prefix}"));
    format!(
        "#!/bin/sh
# From `caravel project install-hook`: no commits with unencrypted secrets.
# The check reads the files on disk, so they must match what is being committed.
if ! git diff --quiet -- {files}; then
  echo 'caravel: some Caravel files have changes that are not staged; git add them first' >&2
  exit 1
fi
caravel project validate --no-run {project} || exit 1
"
    )
}

fn install_hook(dir: &Path) -> Result<bool> {
    let base = Project::open(dir)?.base;
    let found = git(
        &base,
        &["rev-parse", "--show-prefix", "--git-path", "hooks"],
    )?
    .with_context(|| format!("{} is not in a git repository", base.display()))?;
    let (prefix, hooks) = found
        .trim_end_matches('\n')
        .split_once('\n')
        .context("git did not say where its hooks are")?;
    let hook = hook(prefix);
    let path = base.join(hooks).join("pre-commit");
    // Such a directory is often shared by every repository the user has.
    let shared = git(&base, &["config", "--get", "core.hooksPath"])?.is_some();
    if fs::read_to_string(&path).is_ok_and(|text| text == hook) {
        say!("already installed: {}", path.display());
        return Ok(true);
    }
    if shared || path.symlink_metadata().is_ok() {
        let lines: Vec<&str> = hook.lines().skip(1).collect();
        bail!(
            "{}, so nothing was changed. To use the check, add this to {}:\n\n{}",
            if shared {
                "git is set to take hooks from a directory of your own (core.hooksPath)"
            } else {
                "there is already a pre-commit hook"
            },
            path.display(),
            lines.join("\n")
        );
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    }
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&path)
        .and_then(|mut f| f.write_all(hook.as_bytes()))
        .with_context(|| format!("writing {}", path.display()))?;
    say!("installed {}", path.display());
    Ok(true)
}

fn validate(
    path: &Path,
    no_run: bool,
    facts_file: Option<PathBuf>,
    facts_dirs: Vec<PathBuf>,
) -> Result<bool> {
    let project = Project::open(path)?;
    let mut ok = true;
    // Files that nothing requires on this machine must still parse.
    if path.is_dir() || no_run {
        let lua = mlua::Lua::new();
        let files = match path.is_dir() {
            true => manifests(&project.base)?,
            false => vec![project.entry.clone()],
        };
        for file in files {
            let mut code = fs::read_to_string(&file)?;
            // Templates are checked even if nothing on this machine uses them.
            if file.extension().is_some_and(|e| e == TEMPLATE) {
                match template::compile(&code) {
                    Ok(compiled) => code = compiled,
                    Err(e) => {
                        complain!("{} {}: {e}", output::error(), project.relative(&file));
                        ok = false;
                        continue;
                    }
                }
            }
            let name = format!("@{}", project.relative(&file));
            if let Err(e) = lua.load(code).set_name(name).into_function() {
                complain!("{} {e}", output::error());
                ok = false;
            }
        }
    }
    if ok && !no_run {
        let options = Options {
            check: true,
            validate_only: true,
            facts_dirs,
            facts_file,
            ..Options::default()
        };
        if let Some(error) = engine::apply(path, options)?.error {
            complain!("{} {error}", output::error());
            ok = false;
        }
    }
    for problem in secrets::problems(&project.base, &project.secrets)? {
        complain!("{} {problem}", output::error());
        ok = false;
    }
    if ok {
        say!("{} is valid", path.display());
    }
    Ok(ok)
}

/// Every .cvl and .tmpl file below `dir`, skipping hidden folders and symlinked ones.
fn manifests(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut found = vec![];
    for entry in fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            found.extend(manifests(&path)?);
        } else if path
            .extension()
            .is_some_and(|e| e == EXTENSION || e == TEMPLATE)
        {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}
