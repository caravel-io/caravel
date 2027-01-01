//! A throwaway Caravel project driven through the real `caravel` binary.
//!
//! In file contents, `OUT` stands for a directory the manifests may write to.

#![allow(dead_code)] // Each test file uses its own part of this.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use tempfile::TempDir;

pub struct Project(TempDir);

pub struct Run {
    pub success: bool,
    /// stdout and stderr together.
    pub output: String,
    /// The JSON report, for `apply` runs that got as far as writing one.
    pub report: Value,
}

impl Run {
    /// `(unchanged, changed, would_change, failed, skipped)`.
    pub fn counts(&self) -> (u64, u64, u64, u64, u64) {
        let n = |key: &str| self.report["summary"][key].as_u64().unwrap_or(0);
        (
            n("unchanged"),
            n("changed"),
            n("would_change"),
            n("failed"),
            n("skipped"),
        )
    }

    pub fn ok(&self) -> &Self {
        assert!(self.success, "expected success:\n{}", self.output);
        self
    }

    /// Require output that mentions `text`.
    pub fn says(&self, text: &str) -> &Self {
        let output = &self.output;
        assert!(output.contains(text), "missing {text:?} in:\n{output}");
        self
    }

    /// Require a failure whose output mentions `text`.
    pub fn fails_with(&self, text: &str) -> &Self {
        assert!(!self.success, "expected failure:\n{}", self.output);
        assert!(
            self.output.contains(text),
            "missing {text:?} in:\n{}",
            self.output
        );
        self
    }
}

impl Project {
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self::named(".tmp", files)
    }

    /// The name of its folder begins with `prefix`.
    pub fn named(prefix: &str, files: &[(&str, &str)]) -> Self {
        let project = Self(TempDir::with_prefix(prefix).unwrap());
        fs::create_dir_all(project.root("repo")).unwrap();
        fs::create_dir_all(project.root("out")).unwrap();
        fs::create_dir_all(project.root("facts.d")).unwrap();
        for (name, contents) in files {
            project.write(name, contents);
        }
        project
    }

    pub fn root(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    pub fn expand(&self, text: &str) -> String {
        text.replace("OUT", self.root("out").to_str().unwrap())
    }

    /// Write a file in the project.
    pub fn write(&self, name: &str, contents: &str) {
        let path = self.root("repo").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // What is encrypted can have these three letters by chance.
        let encrypted = name == "secrets.toml"
            || contents.contains("caravel.secret(\"")
            || contents.contains("caravel.unlock{");
        let contents = match encrypted {
            true => contents.to_string(),
            false => self.expand(contents),
        };
        fs::write(path, contents).unwrap();
    }

    pub fn remove(&self, name: &str) {
        fs::remove_file(self.root("repo").join(name)).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root("repo").join(name)).unwrap()
    }

    /// What a manifest wrote under `OUT`.
    pub fn out(&self, name: &str) -> String {
        fs::read_to_string(self.root("out").join(name)).unwrap()
    }

    pub fn out_exists(&self, name: &str) -> bool {
        self.root("out").join(name).symlink_metadata().is_ok()
    }

    pub fn out_mode(&self, name: &str) -> u32 {
        let meta = fs::metadata(self.root("out").join(name)).unwrap();
        meta.permissions().mode() & 0o7777
    }

    pub fn fact(&self, file: &str, contents: &str) {
        fs::write(self.root("facts.d").join(file), contents).unwrap();
    }

    /// Everyone has a home of their own, and so a key of their own.
    pub fn home(&self, who: &str) -> PathBuf {
        self.root(&format!("home/{who}"))
    }

    pub fn key(&self, who: &str) -> PathBuf {
        self.home(who).join(".config/caravel/key.txt")
    }

    /// The start of a `caravel` command in the project as `who`, meaning with that private key.
    pub fn command_as(&self, who: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_caravel"));
        command.args(args);
        if args.first() == Some(&"apply") {
            command.arg("--report").arg(self.root("report.json"));
        }
        if matches!(args.first(), Some(&"apply" | &"facts" | &"validate")) {
            command.arg("--facts-dir").arg(self.root("facts.d"));
        }
        command
            .current_dir(self.root("repo"))
            .env("HOME", self.home(who))
            .env("XDG_CACHE_HOME", self.root("cache"))
            // Through sh, as a script just written can be "busy" while other tests start programs.
            .env("EDITOR", format!("sh {}", self.root("editor.sh").display()))
            .env_remove("VISUAL")
            .env_remove("XDG_STATE_HOME")
            .stdin(Stdio::null());
        command
    }

    pub fn run_as(&self, who: &str, args: &[&str]) -> Run {
        let _ = fs::remove_file(self.root("report.json"));
        self.finished(self.command_as(who, args).output().unwrap())
    }

    /// What came of a command.
    pub fn finished(&self, output: Output) -> Run {
        let Output {
            status,
            stdout,
            stderr,
        } = output;
        Run {
            success: status.success(),
            output: String::from_utf8_lossy(&stdout).into_owned()
                + &String::from_utf8_lossy(&stderr),
            report: fs::read_to_string(self.root("report.json"))
                .map(|t| serde_json::from_str(&t).unwrap())
                .unwrap_or(Value::Null),
        }
    }

    pub fn run(&self, args: &[&str]) -> Run {
        self.run_as("admin", args)
    }

    pub fn apply(&self) -> Run {
        self.run(&["apply", "."])
    }

    pub fn check(&self) -> Run {
        self.run(&["apply", ".", "--check", "--diff"])
    }

    // --- secrets -------------------------------------------------------------

    /// Make `admin` the first admin, and give each host a key listed under its name.
    pub fn secrets(&self, hosts: &[&str], files: &str) {
        let config = self.root("repo/Caravel.toml");
        if !config.exists() {
            fs::write(config, "").unwrap();
        }
        let admin = self.new_key("admin");
        self.run(&["secrets", "admin", "add", "admin", &admin]).ok();
        for host in hosts {
            self.add_host(host).ok();
        }
        if !files.is_empty() {
            self.change_secrets("[files]\n", &format!("[files]\n{files}\n"));
        }
    }

    /// Give a host access, as `admin`.
    pub fn add_host(&self, name: &str) -> Run {
        let key = self.new_key(name);
        self.run(&["secrets", "host", "add", name, &key, "--yes"])
    }

    /// Change `secrets.toml` by hand, which needs a `rekey` if it is about a file that is there.
    pub fn change_secrets(&self, old: &str, new: &str) {
        let text = self.read("secrets.toml");
        assert!(text.contains(old), "{old:?} is not in:\n{text}");
        self.write("secrets.toml", &text.replacen(old, new, 1));
    }

    pub fn rekey(&self) -> Run {
        self.run(&["secrets", "rekey", "--yes"])
    }

    pub fn new_key(&self, who: &str) -> String {
        let run = self.run_as(who, &["secrets", "key", "create"]);
        run.ok();
        run.output
            .lines()
            .find(|l| l.starts_with("age1"))
            .unwrap()
            .to_string()
    }

    /// `secrets edit` with an "editor" that replaces the file with `contents`.
    pub fn edit(&self, file: &str, contents: &str) -> Run {
        let script = self.root("editor.sh");
        fs::write(
            &script,
            format!("#!/bin/sh\ncat > \"$1\" <<'END_OF_FILE'\n{contents}\nEND_OF_FILE\n"),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        self.run(&["secrets", "edit", file])
    }
}

/// Run git as someone with a name, and return what it prints.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let mut git = Command::new("git");
    let run = git.arg("-C").arg(dir).args(identity).args(args).output();
    let run = run.unwrap();
    let error = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "git {args:?}: {error}");
    String::from_utf8(run.stdout).unwrap()
}

impl Project {
    /// Put the module in `repo` in a repository, whose `origin` is `address`. That is a bare repository in the folder
    /// `remotes`, which a program in place of `ssh` leads to. Returns its folder.
    pub fn with_remote(&self, address: &str) -> PathBuf {
        let path = address.rsplit(':').next().unwrap();
        let remote = self.root("remotes").join(path);
        fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        self.write(
            "../ssh.sh",
            &format!(
                "for last; do :; done\ncd {} && eval \"$last\"\n",
                self.root("remotes").display()
            ),
        );
        let repo = self.root("repo");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        git(&repo, &["remote", "add", "origin", address]);
        self.push();
        remote
    }

    pub fn ssh(&self) -> String {
        format!("sh {}", self.root("ssh.sh").display())
    }

    /// Push the branch, as an author does with every change.
    pub fn push(&self) {
        let setting = format!("core.sshCommand={}", self.ssh());
        git(
            &self.root("repo"),
            &[
                "-c",
                &setting,
                "push",
                "-q",
                "--no-follow-tags",
                "origin",
                "main",
            ],
        );
    }

    /// `caravel module publish`.
    pub fn publish(&self, args: &[&str]) -> Command {
        let mut publish = self.command_as("admin", &[&["module", "publish"], args].concat());
        publish.env("GIT_SSH_COMMAND", self.ssh());
        publish
    }
}
