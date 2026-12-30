//! `caravel init`: set up a project or a module, or add what one does not have yet.
//!
//! Nothing that exists is changed. Questions are asked only on a terminal, and only about what no
//! option answers.

use std::fs;
use std::path::{Path, PathBuf, absolute};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::module::CARGO;
use caravel_protocol::module::check_module_name;
use caravel_protocol::release::website;
use clap::{Args, ValueEnum};

use super::validate::TEMPLATE;
use crate::command::git;
use crate::docs::BOOK;
use crate::module::git::LOCK_FILE;
use crate::output;
use crate::project::{CONFIG_FILE, EXTENSION, module_name};
use crate::resource::common::shell_quote;
use crate::secrets;

pub const HELP: &str = "Start a project or a module, or add CI or a git hook to one.

A project says how your hosts should be. A module has resources for projects to use, in a
repository of its own. In a folder that is set up already, this adds what you choose. It never
changes a file that exists.

On a terminal, it asks about what you leave out. Elsewhere, it only does what the options say, and
makes a project unless --module is there.";

#[derive(Args)]
pub struct Command {
    /// The folder, which is created if need be
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Make a module with this name, instead of a project
    #[arg(long, value_name = "NAME")]
    module: Option<String>,
    /// Write a workflow that runs `caravel validate` on every push, and for a module on GitHub also `caravel module test`. In a module with resources in
    /// Rust, also one that publishes its binaries as a release for each tag that starts with v
    #[arg(long, value_enum)]
    ci: Option<Ci>,
    /// Have git run `caravel validate --no-run` before each commit. Git does not share hooks, so
    /// everyone does this once in their own clone
    #[arg(long)]
    hook: bool,
    /// Only write `Caravel.toml`: no example files, and no questions
    #[arg(long, conflicts_with_all = ["ci", "hook", "yes"])]
    bare: bool,
    /// Take the suggested answer to every question
    #[arg(long, short)]
    yes: bool,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Ci {
    Github,
    Gitlab,
    None,
}

/// How questions are answered.
#[derive(Clone, Copy)]
enum Answers {
    Asked,
    Suggested,
    /// Only do what the options say.
    Nothing,
}

pub fn run(command: Command) -> Result<bool> {
    let dir = &command.dir;
    let answers = match (command.yes, output::can_ask()) {
        _ if command.bare => Answers::Nothing,
        (true, _) => Answers::Suggested,
        (_, true) => Answers::Asked,
        _ => Answers::Nothing,
    };
    let exists = dir.join(CONFIG_FILE).exists();
    let chosen = command.ci.is_some() || command.hook;
    if exists && command.module.is_some() {
        bail!(
            "there is a {} already; to make it a module, add [module] with its name to that file",
            dir.join(CONFIG_FILE).display()
        );
    }
    if exists && !chosen && matches!(answers, Answers::Nothing) {
        bail!(
            "there is a {} already; add to the project with --ci or --hook",
            dir.join(CONFIG_FILE).display()
        );
    }
    let module = match command.module {
        _ if exists => None,
        Some(name) => Some(name),
        None => ask_module(dir, answers)?,
    };
    if let Some(name) = &module {
        check_module_name(name)?;
    }
    if exists && !chosen {
        say!("{} is set up already", dir.display());
    }

    // With an option for something to add, that is all to do in an existing project.
    let answers = if exists && chosen {
        Answers::Nothing
    } else {
        answers
    };
    let repository = Repository::around(dir)?;
    let ci = match command.ci {
        Some(ci) => ci,
        None => ask_ci(&repository, answers)?,
    };
    let hook = command.hook || ask_hook(&repository, answers)?;

    let mut additions = vec![];
    if ci != Ci::None {
        let is_module = module.is_some() || (exists && module_name(dir)?.is_some());
        additions.push(add_workflow(&repository, ci, dir, is_module)?);
        if ci == Ci::Github && dir.join(CARGO).is_file() {
            let (path, text) = release_on_github(&repository);
            additions.push(new_file(path, text)?);
        }
    }
    if hook {
        additions.push(add_hook(&repository)?);
    }

    let nothing = additions.is_empty();
    if !exists {
        create(dir, module.as_deref(), command.bare)?;
    }
    for addition in additions {
        addition.write()?;
    }
    if exists && nothing {
        say!("nothing to add");
    }
    Ok(true)
}

// --- questions ---------------------------------------------------------------

/// Ask for one of `options`. Enter takes the suggested one.
fn choose(question: &str, options: &[&str], suggested: usize) -> Result<usize> {
    let listed: Vec<String> = (options.iter().enumerate())
        .map(|(i, option)| format!("[{}] {option}", i + 1))
        .collect();
    let question = format!("{question} {} ({}): ", listed.join("  "), suggested + 1);
    loop {
        let answer = output::ask(&question)?;
        if answer.trim().is_empty() {
            return Ok(suggested);
        }
        match answer.trim().parse::<usize>() {
            Ok(n) if (1..=options.len()).contains(&n) => return Ok(n - 1),
            _ => say!("answer with a number from 1 to {}", options.len()),
        }
    }
}

/// The name of the module to make, or `None` for a project.
fn ask_module(dir: &Path, answers: Answers) -> Result<Option<String>> {
    if !matches!(answers, Answers::Asked) {
        return Ok(None);
    }
    let kinds = ["a project for my hosts", "a module to share"];
    if choose("What are you making?", &kinds, 0)? == 0 {
        return Ok(None);
    }
    // caravel-my-app is usually the module my_app.
    let folder = absolute(dir)?;
    let folder = folder.file_name().unwrap_or_default().to_string_lossy();
    let suggested = folder.strip_prefix("caravel-").unwrap_or(&folder);
    let suggested = suggested.to_lowercase().replace('-', "_");
    let suggested = Some(suggested).filter(|name| check_module_name(name).is_ok());
    let question = match &suggested {
        Some(name) => format!("Name of the module ({name}): "),
        None => "Name of the module: ".into(),
    };
    loop {
        let answer = output::ask(&question)?;
        let name = match (answer.trim(), &suggested) {
            ("", Some(name)) => name,
            // The end of the input, not an empty line.
            ("", None) if answer.is_empty() => bail!("a module needs a name; use --module"),
            (name, _) => name,
        };
        match check_module_name(name) {
            Ok(()) => return Ok(Some(name.to_string())),
            Err(e) => say!("{e}"),
        }
    }
}

fn ask_ci(repository: &Repository, answers: Answers) -> Result<Ci> {
    let all = [Ci::Github, Ci::Gitlab];
    if all.iter().any(|ci| workflow(repository, *ci).0.exists()) {
        return Ok(Ci::None);
    }
    let suggested = repository.host();
    Ok(match answers {
        Answers::Nothing => Ci::None,
        Answers::Suggested => suggested,
        Answers::Asked => {
            let question = "Check the code on every push, with";
            let options = [Ci::Github, Ci::Gitlab, Ci::None];
            let suggested = options.iter().position(|ci| *ci == suggested);
            let names = ["GitHub", "GitLab", "neither"];
            options[choose(question, &names, suggested.unwrap_or(2))?]
        }
    })
}

fn ask_hook(repository: &Repository, answers: Answers) -> Result<bool> {
    let possible = (repository.hook.as_ref()).is_some_and(|path| path.symlink_metadata().is_err());
    if !possible || repository.shared_hooks {
        return Ok(false);
    }
    Ok(match answers {
        Answers::Nothing => false,
        Answers::Suggested => true,
        Answers::Asked => {
            let question = "Check for mistakes and unencrypted secrets before each commit? [Y/n] ";
            output::agrees(question, true)?
        }
    })
}

// --- files -------------------------------------------------------------------

fn create(dir: &Path, module: Option<&str>, bare: bool) -> Result<()> {
    let needs = format!(
        "caravel = \">={}.{}\"\n",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR")
    );
    let init = format!("init.{EXTENSION}");
    let mut files = vec![];
    if let Some(name) = module {
        let config = format!("{needs}\n[module]\nname = \"{name}\"\n");
        files.push((CONFIG_FILE.to_string(), config));
    } else {
        files.push((CONFIG_FILE.to_string(), needs));
        // Someone who has manifests already needs no example.
        if !bare && !dir.join(&init).exists() {
            files.extend(starter(init));
        }
    }
    // Check all before writing any.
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
    let attributes = Some(attributes).filter(|(name, _)| !bare && !dir.join(name).exists());
    for (name, contents) in files.into_iter().chain(attributes) {
        let path = dir.join(name);
        output::create_file(&path, contents.as_bytes(), 0o666)?;
        say!("created {}", path.display());
    }
    Ok(())
}

/// A small project that shows how its parts fit together.
fn starter(init: String) -> [(String, String); 4] {
    [
        (
            init,
            "-- Preview with: caravel apply . --check --diff\n\
             local data = require(\"data/common\")\n\n\
             -- Copied as it is.\n\
             caravel.core.File{\n  path   = \"/tmp/caravel-motd\",\n  \
             source = \"files/motd\",\n}\n\n\
             -- Filled in from vars.\n\
             caravel.core.File{\n  path     = \"/tmp/caravel-hello\",\n  \
             template = \"templates/hello.tmpl\",\n  vars     = { greeting = data.greeting },\n}\n"
                .into(),
        ),
        (
            "files/motd".into(),
            "This server is managed by Caravel.\n".into(),
        ),
        (
            format!("templates/hello.{TEMPLATE}"),
            "<%= greeting %> from <%= facts.network.hostname %>\n".into(),
        ),
        (
            format!("data/common.{EXTENSION}"),
            "-- Values every host shares. A file named data/<hostname>.cvl is for one host.\n\
             return {\n  greeting = \"ahoy\",\n}\n"
                .into(),
        ),
    ]
}

/// The git repository that a folder is in, if any.
struct Repository {
    /// Its top, or the folder itself if there is none.
    top: PathBuf,
    /// The folder in it: empty, or a path ending in `/`.
    prefix: String,
    /// Where its pre-commit hook goes. `None` if there is no repository.
    hook: Option<PathBuf>,
    /// Whether the user keeps the hooks of every repository in one place.
    shared_hooks: bool,
}

impl Repository {
    fn around(dir: &Path) -> Result<Self> {
        let dir = absolute(dir)?;
        // The folder may not be there yet.
        let there = dir.ancestors().find(|d| d.is_dir());
        let there = there.context("there is no such folder")?;
        let missing = dir.strip_prefix(there)?;
        let ask = |args: &[&str]| -> Result<Option<String>> {
            let answer = git(there, args).ok().flatten();
            Ok(answer.map(|text| text.trim_end_matches('\n').to_string()))
        };
        let (Some(top), Some(prefix), Some(hooks)) = (
            ask(&["rev-parse", "--show-toplevel"])?,
            ask(&["rev-parse", "--show-prefix"])?,
            ask(&["rev-parse", "--git-path", "hooks"])?,
        ) else {
            return Ok(Self {
                top: dir,
                prefix: String::new(),
                hook: None,
                shared_hooks: false,
            });
        };
        let mut prefix = prefix;
        for part in missing {
            prefix += &format!("{}/", part.to_string_lossy());
        }
        Ok(Self {
            top: top.into(),
            prefix,
            hook: Some(there.join(hooks).join("pre-commit")),
            shared_hooks: ask(&["config", "--get", "core.hooksPath"])?.is_some(),
        })
    }

    /// The CI that goes with where the repository is.
    fn host(&self) -> Ci {
        let remote = git(&self.top, &["remote", "get-url", "origin"]);
        let website = website(&remote.ok().flatten().unwrap_or_default());
        // Only the host: the name of a repository can have `gitlab` in it as well.
        match website.as_deref().and_then(|url| url.split('/').nth(2)) {
            Some("github.com") => Ci::Github,
            Some(host) if host.contains("gitlab") => Ci::Gitlab,
            _ => Ci::None,
        }
    }

    /// The folder, as a command run at the top of the repository names it.
    fn folder(&self) -> String {
        match self.prefix.trim_end_matches('/') {
            "" => ".".into(),
            folder => shell_word(folder),
        }
    }
}

/// `text` for a shell, quoted only if need be.
fn shell_word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._/-".contains(c);
    match !text.starts_with('-') && text.chars().all(plain) {
        true => text.into(),
        false => shell_quote(text),
    }
}

const INSTALL: &str = "https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh";

/// Where it goes first. Not `curl | sh`, which counts as passed if the download fails.
const SCRIPT: &str = "/tmp/install-caravel.sh";

/// A workflow and where it goes.
fn workflow(repository: &Repository, ci: Ci) -> (PathBuf, String) {
    let folder = repository.folder();
    let facts = shell_word(&format!("{}facts", repository.prefix));
    let about = format!(
        "# From `caravel init`: checks the code on every push.
#
# If there is a folder {}facts, it checks for the hosts whose facts are in it. Otherwise, it
# uses the facts of the machine that this runs on. See
# {BOOK}guide/projects/#checking-every-change",
        repository.prefix
    );
    let validate = |indent: &str| {
        [
            &format!("if [ -d {facts} ]; then"),
            &format!("  caravel validate {folder} --facts {facts}"),
            "else",
            &format!("  caravel validate {folder}"),
            "fi",
        ]
        .map(|line| format!("{indent}{line}\n"))
        .concat()
    };
    let script = SCRIPT;
    let download = format!("curl -fsSL -o {script} {INSTALL}");
    match ci {
        Ci::Gitlab => (
            repository.top.join(".gitlab-ci.yml"),
            format!(
                "{about}

caravel:
  image: debian:stable-slim
  before_script:
    - apt-get update -q && apt-get install -q -y curl ca-certificates git
    - {download}
    - sh {script}
  script:
    - |
{}",
                validate("      ")
            ),
        ),
        _ => (
            repository.top.join(".github/workflows/caravel.yml"),
            format!(
                "{about}

name: Caravel

# A pull request shows the check of the branch it is from. To also check those from forks, use
# [push, pull_request]. Those from this repository are then checked twice.
on: push

permissions:
  contents: read

jobs:
  validate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v5
      - name: Install Caravel
        run: |
          {download}
          sudo sh {script}
      - name: Check the code
        run: |
{}",
                validate("          ")
            ),
        ),
    }
}

/// What has to be there to compile for the systems that a release is for.
const TARGETS: &str = "rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl";

const ABOUT_RELEASES: &str = "# From `caravel init`: publishes the binaries of the module for each tag that starts with v, such
# as v1.0.0. It fails if what `caravel module build` writes was not committed. See";

/// Publishes the binaries of a module in Rust.
fn release_on_github(repository: &Repository) -> (PathBuf, String) {
    let folder = repository.folder();
    let text = format!(
        "{ABOUT_RELEASES}
# {BOOK}guide/deploying-modules/

name: Release

on:
  push:
    tags: [\"v*\"]

permissions:
  contents: write

jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v5
      - name: Install Caravel
        run: |
          curl -fsSL -o {SCRIPT} {INSTALL}
          sudo sh {SCRIPT}
      - name: Compile
        run: |
          {TARGETS}
          cd {folder}
          caravel module build --release
      - name: Publish
        env:
          GH_TOKEN: ${{{{ github.token }}}}
        run: |
          cd {folder}
          gh release create \"$GITHUB_REF_NAME\" --verify-tag --generate-notes artifacts/release/*
"
    );
    let path = repository.top.join(".github/workflows/caravel-release.yml");
    (path, text)
}

/// The same for GitLab, which keeps the files as a package. Links in the release lead to them.
fn release_on_gitlab(repository: &Repository, dir: &Path) -> Result<String> {
    let folder = repository.folder();
    let name = module_name(dir)?.with_context(|| {
        format!("a release needs the name of the module: add [module] with name to {CONFIG_FILE}")
    })?;
    Ok(format!(
        "{ABOUT_RELEASES}
# {BOOK}guide/deploying-modules/
caravel-release:
  image: rust:slim
  rules:
    - if: $CI_COMMIT_TAG =~ /^v/
  before_script:
    - apt-get update -q && apt-get install -q -y curl ca-certificates git
    - curl -fsSL -o {SCRIPT} {INSTALL}
    - sh {SCRIPT}
    - {TARGETS}
  script:
    - |
      set -e
      cd {folder}
      caravel module build --release
      project=\"$CI_API_V4_URL/projects/$CI_PROJECT_ID\"
      links=
      for path in artifacts/release/*; do
        file=${{path##*/}}
        url=\"$project/packages/generic/{name}/$CI_COMMIT_TAG/$file\"
        curl -fsS --header \"JOB-TOKEN: $CI_JOB_TOKEN\" --upload-file \"$path\" \"$url\"
        links=\"$links${{links:+,}}{{\\\"name\\\":\\\"$file\\\",\\\"url\\\":\\\"$url\\\",\\\"direct_asset_path\\\":\\\"/$file\\\"}}\"
      done
      curl -fsS --header \"JOB-TOKEN: $CI_JOB_TOKEN\" --header 'Content-Type: application/json' \\
        --data \"{{\\\"tag_name\\\":\\\"$CI_COMMIT_TAG\\\",\\\"assets\\\":{{\\\"links\\\":[$links]}}}}\" \"$project/releases\"
"
    ))
}

/// Something to add to a repository. Whether it can be is known before anything is written.
struct Addition {
    path: PathBuf,
    text: String,
    mode: u32,
}

impl Addition {
    fn write(self) -> Result<()> {
        let shown = output::shown(&self.path);
        if fs::read_to_string(&self.path).is_ok_and(|found| found == self.text) {
            say!("already there: {}", shown);
            return Ok(());
        }
        output::create_file(&self.path, self.text.as_bytes(), self.mode)?;
        say!("created {}", shown);
        Ok(())
    }
}

fn add_workflow(repository: &Repository, ci: Ci, dir: &Path, is_module: bool) -> Result<Addition> {
    let (path, mut text) = workflow(repository, ci);
    if ci == Ci::Github && is_module {
        text += &format!(
            "      - name: Test the module
        run: |
          cd {}
          if [ -f {CARGO} ]; then {TARGETS}; fi
          caravel module test
",
            repository.folder()
        );
    }
    // GitLab has everything in one file.
    if ci == Ci::Gitlab && dir.join(CARGO).is_file() {
        let release = release_on_gitlab(repository, dir)?;
        if fs::read_to_string(&path).is_ok_and(|found| found == text) {
            bail!(
                "{} exists already, so nothing was changed. To publish releases, add this to it:\n\n{release}",
                path.display()
            );
        }
        text = format!("{text}\n{release}");
    }
    new_file(path, text)
}

fn new_file(path: PathBuf, text: String) -> Result<Addition> {
    if fs::read_to_string(&path).is_ok_and(|found| found != text) {
        bail!(
            "{} exists already, so nothing was changed. To use it, add this to it:\n\n{text}",
            path.display()
        );
    }
    Ok(Addition {
        path,
        text,
        mode: 0o666,
    })
}

/// The pre-commit hook for the project at `prefix` in its repository.
fn hook(prefix: &str) -> String {
    let files = [
        format!("*.{EXTENSION}"),
        format!("*.{TEMPLATE}"),
        CONFIG_FILE.to_string(),
        LOCK_FILE.to_string(),
        secrets::LOCK_FILE.to_string(),
    ]
    .map(|name| shell_quote(&format!("{prefix}{name}")))
    .join(" ");
    // What these can use, in the folders that projects have by convention.
    let folders = ["data", "facts", "files", "modules", "templates"]
        .map(|name| shell_quote(&format!("{prefix}{name}/")))
        .join(" ");
    let project = shell_quote(&format!("./{prefix}"));
    format!(
        "#!/bin/sh
# From `caravel init --hook`: no commits with mistakes or unencrypted secrets.
# The check reads the files on disk, so they must match what is being committed.
if ! git diff --quiet -- {files}; then
  echo 'caravel: some Caravel files have changes that are not staged; git add them first' >&2
  exit 1
fi
caravel validate --no-run {project} || exit 1
new=$(git ls-files --others --exclude-standard -- {files} {folders})
if [ -n \"$new\" ]; then
  echo 'caravel: these files are not in git, so your hosts will not get them:' >&2
  echo \"$new\" | sed 's/^/  /' >&2
fi
"
    )
}

fn add_hook(repository: &Repository) -> Result<Addition> {
    let path = (repository.hook.clone())
        .with_context(|| format!("{} is not in a git repository", repository.top.display()))?;
    let text = hook(&repository.prefix);
    let is_ours = fs::read_to_string(&path).is_ok_and(|found| found == text);
    if !is_ours && (repository.shared_hooks || path.symlink_metadata().is_ok()) {
        let lines: Vec<&str> = text.lines().skip(1).collect();
        bail!(
            "{}, so nothing was changed. To use the check, add this to {}:\n\n{}",
            if repository.shared_hooks {
                "git is set to take hooks from a directory of your own (core.hooksPath)"
            } else {
                "there is already a pre-commit hook"
            },
            path.display(),
            lines.join("\n")
        );
    }
    Ok(Addition {
        path,
        text,
        mode: 0o755,
    })
}
