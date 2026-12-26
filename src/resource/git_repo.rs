//! Checkouts of git repositories.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::{Group, Uid, User};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{Ensure, PATH, as_user, check_path, clean, find_user};
use super::file::{self, File, refuse_mounts};
use super::{Context, Resource, State};
use crate::command;
use crate::place::Place;
use crate::report::Change;

/// A checkout of a git repository, kept at a branch, tag or commit.
///
/// With a branch, every run asks the server for the latest commit and moves to it. A tag or
/// commit stays where it is, without asking again. Check mode asks too, but downloads nothing.
///
/// If someone changed files that are in git, or made commits that are not on the server, the
/// run stops and says so, unless `force` is set. Files that git does not know are left alone.
///
/// Git runs as `owner`, with that user's SSH keys and settings. It cannot ask for a password,
/// or whether to trust a new server, so put the server in `known_hosts` first. Every user can
/// see the address, so one that holds a secret is an error.
///
/// ```lua
/// caravel.core.GitRepo{
///   path = "/srv/app",
///   source = "https://github.com/example/app.git",
///   ref = "v1.4.0",
///   owner = "app",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct GitRepo {
    /// Absolute path of the checkout. The folder it is in must exist.
    pub path: PathBuf,
    /// Whether it should be there. Defaults to `"present"`. `"absent"` deletes the folder with
    /// everything in it.
    #[serde(default)]
    pub ensure: Ensure,
    /// Address of the repository, such as `"https://github.com/example/app.git"` or
    /// `"git@github.com:example/app.git"`. One that is not encrypted, such as `http://`, needs a
    /// full commit as `ref`. Required unless `ensure = "absent"`.
    pub source: Option<String>,
    /// Branch, tag or full commit. If a branch and a tag share the name, the tag is used.
    /// Defaults to the main branch of the repository.
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    /// Absolute path of the private SSH key to use, such as a deploy key. `owner` must be able to
    /// read it, and nobody else. Defaults to the keys of that user.
    pub ssh_key: Option<PathBuf>,
    /// Download only the latest commit, without its history. Faster for a large repository, but
    /// `git log` and `git describe` then have little to go by. It does not shorten the history
    /// of a checkout that has it.
    #[serde(default)]
    pub shallow: bool,
    /// Also check out the submodules, and theirs. They come from the addresses in the
    /// repository.
    #[serde(default)]
    pub submodules: bool,
    /// Throw away changes made in the checkout, and commits that are not on the server.
    #[serde(default)]
    pub force: bool,
    /// User that owns the checkout and runs git. Defaults to the user running Caravel. Changing
    /// it later is an error: remove the checkout first.
    pub owner: Option<String>,
}

/// What a `GitRepo` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct GitRepoHandle {
    /// The normalised path.
    path: String,
    /// The commit that is checked out; `nil` if there is none.
    commit: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

const QUICK: Duration = Duration::from_secs(120);
const FETCH: Duration = Duration::from_secs(3600);
/// Marks what Caravel checked out, which is then known not to be someone's own work.
const MARK: &str = "refs/caravel/head";

/// What `ref` stands for.
#[derive(Debug, PartialEq)]
struct Target {
    commit: String,
    kind: Kind,
}

#[derive(Debug, PartialEq)]
enum Kind {
    Branch(String),
    Tag(String),
    Commit,
}

/// Runs git in one directory, as one user.
struct Git {
    user: Option<User>,
    cwd: PathBuf,
    /// Git must not use a repository further up.
    ceiling: PathBuf,
    /// How git should start ssh.
    ssh: String,
    /// Whether to look into submodules too.
    submodules: bool,
}

/// Lists the files that someone changed in a submodule, with their path from the top.
const SUBMODULE_EDITS: &str = "git status --porcelain --untracked-files=no --ignore-submodules | \
                               sed \"s|^...|$displaypath/|\"";
/// Prints a commit that is only in this submodule, if there is one.
const SUBMODULE_COMMITS: &str = "git rev-list --max-count=1 HEAD --not --remotes --tags \
                                 '--glob=refs/caravel/*' --";

impl Git {
    fn run(&self, args: &[&str], timeout: Duration) -> Result<command::Output> {
        let mut git = as_user(self.user.as_ref(), "git")?;
        let home = match &self.user {
            Some(user) => Some(user.dir.clone()),
            None => User::from_uid(Uid::effective())?.map(|u| u.dir),
        };
        // An address or key for the user running Caravel is of no use to another.
        let keep = std::env::vars_os().filter(|(name, _)| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            name.ends_with("_proxy") || (name == "ssh_auth_sock" && self.user.is_none())
        });
        git.args(args)
            .env_clear()
            .envs(keep)
            .env("PATH", PATH)
            .env("HOME", home.unwrap_or_else(|| "/".into()))
            .env("LC_ALL", "C.UTF-8")
            .env("GIT_TERMINAL_PROMPT", "0")
            // Without it, looking would also write to the index.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_SSH_COMMAND", &self.ssh)
            .env("GIT_CEILING_DIRECTORIES", &self.ceiling)
            .current_dir(&self.cwd);
        command::run(&mut git, Some(timeout))
    }

    fn ok_within(&self, args: &[&str], timeout: Duration) -> Result<String> {
        let output = self.run(args, timeout)?;
        if !output.status.success() {
            let what = args.first().unwrap_or(&"");
            bail!("git {what} failed: {}", output.explain());
        }
        Ok(output.stdout)
    }

    fn ok(&self, args: &[&str]) -> Result<String> {
        self.ok_within(args, QUICK)
    }

    /// The commit that `name` leads to, if it is known here.
    fn commit(&self, name: &str) -> Result<Option<String>> {
        let name = format!("{name}^{{commit}}");
        let output = self.run(&["rev-parse", "--verify", "--quiet", &name], QUICK)?;
        Ok((output.status.success()).then(|| output.stdout.trim().to_string()))
    }

    fn origin(&self) -> Result<Option<String>> {
        let output = self.run(&["config", "--get", "remote.origin.url"], QUICK)?;
        Ok((output.status.success()).then(|| output.stdout.trim_end().to_string()))
    }

    /// Files in git that someone changed.
    fn edits(&self) -> Result<Vec<String>> {
        let status = self.ok(&[
            "status",
            "--porcelain",
            "--untracked-files=no",
            "--ignore-submodules",
        ])?;
        let files = status.lines().filter_map(|l| Some(l.get(3..)?.to_string()));
        let mut edits: Vec<String> = files.collect();
        if self.submodules {
            let inside = self.in_submodules(SUBMODULE_EDITS)?;
            edits.extend(inside.lines().map(String::from));
        }
        Ok(edits)
    }

    fn in_submodules(&self, script: &str) -> Result<String> {
        self.ok(&["submodule", "--quiet", "foreach", "--recursive", script])
    }

    /// Whether every submodule is there, at the commit that the checkout asks for.
    fn has_submodules(&self) -> Result<bool> {
        let status = self.ok(&["submodule", "status", "--recursive"])?;
        Ok(status.lines().all(|l| l.starts_with(' ')))
    }

    /// The commits before which history was left out; empty if there are none.
    fn cuts(&self) -> Result<Vec<String>> {
        // The directory is held, so this is the way to a file in it.
        let real = fs::canonicalize(&self.cwd)?;
        let Some((_, bytes)) = Place::find(&real.join(".git/shallow"))?.read()? else {
            return Ok(vec![]);
        };
        let text = String::from_utf8_lossy(&bytes);
        Ok(text.lines().map(String::from).collect())
    }

    /// Whether some of the history of what is checked out was left out.
    fn is_shallow(&self) -> Result<bool> {
        let cuts = self.cuts()?;
        if cuts.is_empty() || self.commit("HEAD")?.is_none() {
            return Ok(false);
        }
        let starts = self.ok(&["rev-list", "--max-parents=0", "HEAD", "--"])?;
        Ok(starts.lines().any(|s| cuts.iter().any(|c| c == s)))
    }

    /// Whether moving away from here would lose commits that exist nowhere else.
    fn has_own_commits(&self, branch: Option<&str>) -> Result<bool> {
        let branch = branch.map(|b| format!("refs/heads/{b}"));
        let mut args = vec!["rev-list", "--max-count=1"];
        for name in ["HEAD"].into_iter().chain(branch.as_deref()) {
            if self.commit(name)?.is_some() {
                args.push(name);
            }
        }
        if args.len() == 2 {
            return Ok(false); // nothing checked out yet
        }
        args.extend([
            "--not",
            "--remotes",
            "--tags",
            "--glob=refs/caravel/*",
            "--",
        ]);
        if !self.ok(&args)?.trim().is_empty() {
            return Ok(true);
        }
        Ok(self.submodules && !self.in_submodules(SUBMODULE_COMMITS)?.trim().is_empty())
    }
}

fn is_commit(name: &str) -> bool {
    matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Find what `reference` stands for in the output of `git ls-remote --symref`.
fn resolve(listed: &str, reference: Option<&str>) -> Option<Target> {
    let find = |name: &str| {
        listed.lines().find_map(|line| {
            let (value, found) = line.split_once('\t')?;
            (found == name && !value.starts_with("ref: ")).then(|| value.to_string())
        })
    };
    let Some(reference) = reference else {
        let head = listed.lines().find_map(|line| {
            let name = line.strip_prefix("ref: refs/heads/")?;
            name.strip_suffix("\tHEAD")
        })?;
        return Some(Target {
            commit: find("HEAD")?,
            kind: Kind::Branch(head.to_string()),
        });
    };
    let tag = format!("refs/tags/{reference}");
    // An annotated tag is listed twice; this is the commit it is on.
    if let Some(commit) = find(&format!("{tag}^{{}}")).or_else(|| find(&tag)) {
        return Some(Target {
            commit,
            kind: Kind::Tag(reference.to_string()),
        });
    }
    Some(Target {
        commit: find(&format!("refs/heads/{reference}"))?,
        kind: Kind::Branch(reference.to_string()),
    })
}

fn installed() -> bool {
    ["/usr/bin/git", "/usr/local/bin/git", "/bin/git"]
        .iter()
        .any(|p| Path::new(p).exists())
}

impl GitRepo {
    fn source(&self) -> Result<&str> {
        self.source.as_deref().context("source is required")
    }

    fn user(&self) -> Result<Option<User>> {
        let Some(name) = &self.owner else {
            return Ok(None);
        };
        let user = find_user(name)?.with_context(|| format!("user {name:?} does not exist"))?;
        Ok(Some(user))
    }

    fn ssh(&self) -> String {
        let mut ssh = "ssh -o BatchMode=yes".to_string();
        if let Some(key) = &self.ssh_key {
            // Git runs this with a shell.
            let key = key.display().to_string().replace('\'', "'\\''");
            ssh += &format!(" -o IdentitiesOnly=yes -i '{key}'");
        }
        ssh
    }

    /// Git, outside any repository.
    fn outside(&self, user: Option<User>) -> Git {
        Git {
            user,
            cwd: "/".into(),
            ceiling: "/".into(),
            ssh: self.ssh(),
            submodules: false,
        }
    }

    /// Git in the checkout.
    fn inside(&self, place: &Place, user: Option<User>) -> Result<Git> {
        let cwd = place.path()?;
        let real = fs::canonicalize(&cwd)?;
        Ok(Git {
            user,
            cwd,
            ceiling: real.parent().unwrap_or(Path::new("/")).to_path_buf(),
            ssh: self.ssh(),
            // Before deleting them, look into any there are.
            submodules: self.submodules || self.ensure == Ensure::Absent,
        })
    }

    /// Whether there is a checkout. Anything else that is not empty is an error.
    fn exists(place: &Place) -> Result<bool> {
        let path = place.declared().display();
        let Some(meta) = place.lstat()? else {
            return Ok(false);
        };
        if !meta.is_dir() {
            bail!("{path} exists and is not a folder");
        }
        let at = place.path()?;
        if fs::symlink_metadata(at.join(".git")).is_ok_and(|m| m.is_dir()) {
            return Ok(true);
        }
        if fs::read_dir(at)?.next().is_some() {
            bail!("{path} holds files, but is not a git checkout; use another path, or empty it");
        }
        Ok(false)
    }

    /// Ask the server.
    fn target(&self, git: &Git) -> Result<Target> {
        let source = self.source()?;
        let reference = self.reference.as_deref();
        if let Some(commit) = reference.filter(|r| is_commit(r)) {
            return Ok(Target {
                commit: commit.to_ascii_lowercase(),
                kind: Kind::Commit,
            });
        }
        let names = match reference {
            Some(name) => vec![
                format!("refs/tags/{name}"),
                format!("refs/tags/{name}^{{}}"),
                format!("refs/heads/{name}"),
            ],
            None => vec!["HEAD".into()],
        };
        let mut args = vec!["ls-remote", "--symref", "--", source];
        args.extend(names.iter().map(String::as_str));
        let listed = git.ok(&args)?;
        resolve(&listed, reference).with_context(|| match reference {
            Some(name) => format!(
                "{source} has no branch or tag {name:?}; a commit must have all of its digits"
            ),
            None => format!("{source} has no main branch; set ref"),
        })
    }

    /// The target, without asking the server if it cannot have moved.
    fn target_from(&self, git: &Git, head: Option<&String>, moved: bool) -> Result<Target> {
        if let (Some(name), Some(head), false) = (&self.reference, head, moved)
            && !is_commit(name)
            && git.commit(&format!("refs/tags/{name}"))?.as_ref() == Some(head)
        {
            return Ok(Target {
                commit: head.clone(),
                kind: Kind::Tag(name.clone()),
            });
        }
        self.target(git)
    }

    fn refuse_loss(&self, git: &Git, branch: Option<&str>) -> Result<()> {
        if !self.force && git.has_own_commits(branch)? {
            bail!(
                "{} has commits that are not on the server; push them, or set force = true to \
                 lose them",
                clean(&self.path).display()
            );
        }
        Ok(())
    }

    fn refuse_edits(&self, edits: &[String]) -> Result<()> {
        if self.force || edits.is_empty() {
            return Ok(());
        }
        let more = match edits.len() {
            0..=5 => String::new(),
            n => format!(" and {} more", n - 5),
        };
        bail!(
            "someone changed files in {}: {}{more}; undo that, or set force = true to throw it \
             away",
            clean(&self.path).display(),
            edits[..edits.len().min(5)].join(", ")
        );
    }

    /// The user that owns an existing checkout, to look into it before deleting it.
    fn owner_of(place: &Place) -> Result<Option<User>> {
        let uid = place.lstat()?.context("it went away")?.uid();
        if uid == Uid::effective().as_raw() {
            return Ok(None);
        }
        let user = User::from_uid(Uid::from_raw(uid))?;
        user.map(Some)
            .with_context(|| format!("its owner, {uid}, is not a user; set force = true"))
    }

    fn check_absent(&self, place: &Place) -> Result<Vec<Change>> {
        if place.lstat()?.is_none() {
            return Ok(vec![]);
        }
        if Self::exists(place)? && !self.force {
            let git = self.inside(place, Self::owner_of(place)?)?;
            self.refuse_edits(&git.edits()?)?;
            self.refuse_loss(&git, None)?;
        }
        Ok(vec![Change::new("ensure", "present", "absent")])
    }

    fn delete(place: &Place) -> Result<()> {
        let Some(meta) = place.lstat()? else {
            return Ok(());
        };
        let at = place.path()?;
        refuse_mounts(&at, place.declared(), meta.dev())?;
        fs::remove_dir_all(&at).with_context(|| format!("deleting {}", place.declared().display()))
    }

    /// Download what is needed for `target`, and return the commit.
    fn fetch(&self, git: &Git, target: &Target, new: bool) -> Result<String> {
        let is_cut = !git.cuts()?.is_empty();
        let depth = match self.shallow {
            true if new || is_cut => Some("--depth=1"),
            false if is_cut => Some("--unshallow"),
            _ => None,
        };
        let fetch = |what: &str| {
            let mut args = vec!["fetch", "--quiet"];
            args.extend(depth);
            args.extend(["origin", what]);
            git.ok_within(&args, FETCH)
        };
        let known = |name: &str| -> Result<String> {
            git.commit(name)?
                .with_context(|| format!("the server has no commit {}", target.commit))
        };
        match &target.kind {
            Kind::Branch(name) => {
                let here = format!("refs/remotes/origin/{name}");
                fetch(&format!("+refs/heads/{name}:{here}"))?;
                known(&here)
            }
            Kind::Tag(name) => {
                let tag = format!("refs/tags/{name}");
                fetch(&format!("+{tag}:{tag}"))?;
                known(&tag)
            }
            Kind::Commit => {
                if depth.is_none() && git.commit(&target.commit)?.is_none() {
                    fetch("+refs/heads/*:refs/remotes/origin/*")?;
                }
                if depth.is_some() || git.commit(&target.commit)?.is_none() {
                    // On its own, which not every server allows.
                    fetch(&target.commit)?;
                }
                known(&target.commit)
            }
        }
    }

    fn update_submodules(&self, git: &Git) -> Result<()> {
        // Their addresses can have changed.
        git.ok(&["submodule", "--quiet", "sync", "--recursive"])?;
        let mut args = vec!["submodule", "--quiet", "update", "--init", "--recursive"];
        if self.shallow {
            args.extend(["--depth", "1"]);
        }
        if self.force {
            args.push("--force");
        }
        git.ok_within(&args, FETCH)?;
        git.in_submodules(&format!("git update-ref {MARK} HEAD"))?;
        Ok(())
    }

    fn update(&self, git: &Git, new: bool) -> Result<()> {
        let source = self.source()?;
        if new {
            git.ok(&["init", "--quiet"])?;
        }
        let origin = git.origin()?;
        let moved = origin.as_deref() != Some(source);
        if moved {
            let how = if origin.is_some() { "set-url" } else { "add" };
            git.ok(&["remote", how, "origin", source])?;
        }
        let head = git.commit("HEAD")?;
        let target = self.target_from(git, head.as_ref(), moved)?;
        let branch = match &target.kind {
            Kind::Branch(name) => Some(name.as_str()),
            _ => None,
        };
        let there = head.as_ref() == Some(&target.commit);
        let submodules = self.submodules && !(there && git.has_submodules()?);
        if !there || submodules {
            self.refuse_loss(git, branch)?;
        }
        let edits = git.edits()?;
        self.refuse_edits(&edits)?;
        if !there || !edits.is_empty() || !self.shallow && git.is_shallow()? {
            self.check_out(git, &target, branch, new)?;
        }
        if submodules || self.submodules && !edits.is_empty() {
            self.update_submodules(git)?;
        }
        Ok(())
    }

    fn check_out(&self, git: &Git, target: &Target, branch: Option<&str>, new: bool) -> Result<()> {
        let commit = self.fetch(git, target, new)?;
        let mut args = vec!["checkout", "--quiet"];
        if self.force {
            args.push("--force");
        }
        let upstream = format!("refs/remotes/origin/{}", branch.unwrap_or_default());
        match branch {
            Some(name) => args.extend(["-B", name, &upstream]),
            None => args.extend(["--detach", &commit]),
        }
        args.push("--");
        git.ok_within(&args, FETCH)?;
        git.ok(&["update-ref", MARK, "HEAD"])?;
        Ok(())
    }
}

impl Resource for GitRepo {
    const TYPE: &'static str = "GitRepo";
    type Handle = GitRepoHandle;

    fn name(&self) -> String {
        clean(&self.path).display().to_string()
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        if clean(&self.path).file_name().is_none() {
            bail!("path must not be the root folder");
        }
        if self.ensure == Ensure::Absent {
            if self.source.is_some()
                || self.reference.is_some()
                || self.owner.is_some()
                || self.ssh_key.is_some()
                || self.shallow
                || self.submodules
            {
                bail!("only path and force can be set with ensure = \"absent\"");
            }
            return Ok(());
        }
        let odd = |c: char| c.is_whitespace() || c.is_control();
        let source = self.source()?;
        if !(source.contains(':') || source.starts_with('/'))
            || source.starts_with('-')
            || source.contains(odd)
        {
            bail!(
                "source must be an address, such as \"https://github.com/example/app.git\", got \
                 {source:?}"
            );
        }
        if let Some(name) = &self.reference
            && (name.is_empty()
                || name.starts_with(['-', '/'])
                || name.contains("..")
                || name.contains(|c: char| odd(c) || "~^:?*[\\".contains(c)))
        {
            bail!("ref must be a branch, a tag or a full commit, got {name:?}");
        }
        if let Some(key) = &self.ssh_key {
            if !key.is_absolute() || key.to_str().is_none_or(|k| k.contains(char::is_control)) {
                bail!(
                    "ssh_key must be the absolute path of a key on this system, got {key:?}; put \
                     it there with a File"
                );
            }
            if source.starts_with("http") || source.starts_with('/') {
                bail!("ssh_key needs an SSH address, such as \"git@github.com:example/app.git\"");
            }
        }
        let plain = ["http://", "git://", "ftp://"];
        if plain.iter().any(|p| source.starts_with(p))
            && !self.reference.as_deref().is_some_and(is_commit)
        {
            bail!(
                "anyone on the network could change what {source} sends; use https:// or ssh, or \
                 set ref to a full commit"
            );
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        if ctx.secret {
            bail!(
                "every user can see the address of a repository, so it must not hold a secret; \
                 use an SSH key, or put the password in ~/.git-credentials of the owner"
            );
        }
        if !installed() {
            if ctx.may_be_supplied() {
                return Ok(vec![Change::new("ensure", Value::Null, Value::Null)]);
            }
            bail!("git is not installed; declare the package \"git\" first");
        }
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Absent {
            return self.check_absent(&place);
        }
        let source = self.source()?;
        if let Some(key) = self.ssh_key.as_ref().filter(|k| !k.exists())
            && !ctx.may_be_supplied()
        {
            bail!(
                "the ssh_key {} does not exist; declare a File first",
                key.display()
            );
        }
        if !Self::exists(&place)? {
            if !place.has_parent() && !ctx.may_be_supplied() {
                let parent = place.declared().parent().unwrap_or(Path::new("/"));
                bail!("parent directory {} does not exist", parent.display());
            }
            let target = self.user().and_then(|u| self.target(&self.outside(u)));
            let commit = match target {
                Ok(target) => json!(target.commit),
                // An earlier step may create the user, or their key.
                Err(_) if ctx.may_be_supplied() => Value::Null,
                Err(error) => return Err(error),
            };
            return Ok(vec![
                Change::new("ensure", "absent", "present"),
                Change::new("source", Value::Null, source),
                Change::new("commit", Value::Null, commit),
            ]);
        }

        let user = self.user()?;
        let uid = user.as_ref().map_or(Uid::effective(), |u| u.uid);
        let has = place.lstat()?.map_or(uid.as_raw(), |m| m.uid());
        if has != uid.as_raw() {
            let has = User::from_uid(Uid::from_raw(has))?.map_or(has.to_string(), |u| u.name);
            bail!(
                "{} belongs to {has}; set owner to that, or remove the checkout first",
                place.declared().display()
            );
        }
        let git = self.inside(&place, user)?;
        let mut changes = Vec::new();
        let origin = git.origin()?;
        let moved = origin.as_deref() != Some(source);
        if moved {
            changes.push(Change::new("source", json!(origin), source));
        }
        let edits = git.edits()?;
        self.refuse_edits(&edits)?;
        if !edits.is_empty() {
            changes.push(Change::new("edits", edits.join(", "), Value::Null));
        }
        let head = git.commit("HEAD")?;
        let target = match self.target_from(&git, head.as_ref(), moved) {
            Ok(target) => target,
            Err(_) if ctx.may_be_supplied() => {
                changes.push(Change::new("commit", json!(head), Value::Null));
                return Ok(changes);
            }
            Err(error) => return Err(error),
        };
        if head.as_ref() != Some(&target.commit) {
            let branch = match &target.kind {
                Kind::Branch(name) => Some(name.as_str()),
                _ => None,
            };
            self.refuse_loss(&git, branch)?;
            changes.push(Change::new("commit", json!(head), target.commit));
        } else if self.submodules && !git.has_submodules()? {
            self.refuse_loss(&git, None)?;
            changes.push(Change::new("submodules", "out of date", "up to date"));
        }
        if !self.shallow && git.is_shallow()? {
            changes.push(Change::new("shallow", true, false));
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Absent {
            Self::delete(&place)?;
            return Ok(State::new());
        }
        let user = self.user()?;
        let was_there = place.lstat()?.is_some();
        let new = !Self::exists(&place)?;
        if new {
            // The user may not be allowed to make it.
            let group = match &user {
                Some(user) => Group::from_gid(user.gid)?.map(|g| g.name),
                None => None,
            };
            let directory = File {
                path: clean(&self.path),
                ensure: file::Ensure::Directory,
                owner: self.owner.clone(),
                group,
                ..File::default()
            };
            directory.converge(&ctx.quiet())?;
        }
        let result = self
            .inside(&place, user)
            .and_then(|git| self.update(&git, new));
        if result.is_err() && new && !was_there {
            // Rather than half a checkout.
            Self::delete(&place)?;
        }
        result.map(|()| State::new())
    }

    fn state(&self) -> Result<State> {
        let mut state = State::from_iter([("path".to_string(), json!(clean(&self.path)))]);
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Present && installed() && Self::exists(&place)? {
            let git = self.inside(&place, self.user()?)?;
            if let Some(commit) = git.commit("HEAD")? {
                state.insert("commit".into(), json!(commit));
            }
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(parameters: Value) -> Result<GitRepo> {
        let mut all = json!({ "path": "/srv/app" });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), parameters) {
            all.extend(more);
        }
        let repo: GitRepo = serde_json::from_value(all)?;
        repo.validate()?;
        Ok(repo)
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let commit = "a".repeat(40);
        for good in [
            json!({ "source": "https://example.org/a.git" }),
            json!({ "source": "git@example.org:a.git", "ref": "feature/x" }),
            json!({ "source": "/srv/git/a.git", "ref": "v1.0" }),
            json!({ "source": "http://example.org/a.git", "ref": commit }),
            json!({ "source": "git@example.org:a.git", "ssh_key": "/etc/k", "shallow": true }),
            json!({ "ensure": "absent", "force": true }),
        ] {
            assert!(repo(good.clone()).is_ok(), "{good}");
        }
        for bad in [
            json!({}),
            json!({ "source": "example/a" }),
            json!({ "source": "--upload-pack=x:y" }),
            json!({ "source": "http://example.org/a.git", "ref": "main" }),
            json!({ "source": "/a", "ref": "-f" }),
            json!({ "source": "/a", "ref": "a..b" }),
            json!({ "source": "/a", "ref": "main~1" }),
            json!({ "source": "/a", "ref": "" }),
            json!({ "source": "/a", "path": "/" }),
            json!({ "source": "/a", "ensure": "absent" }),
            json!({ "source": "git@example.org:a.git", "ssh_key": "files/k" }),
            json!({ "source": "https://example.org/a.git", "ssh_key": "/etc/k" }),
            json!({ "ensure": "absent", "submodules": true }),
        ] {
            assert!(repo(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn quotes_the_key() {
        let fields = json!({ "source": "git@example.org:a.git", "ssh_key": "/a b/it's" });
        let ssh = repo(fields).unwrap().ssh();
        assert!(ssh.ends_with(r"-i '/a b/it'\''s'"), "{ssh}");
    }

    #[test]
    fn finds_what_a_ref_is() {
        let listed = "ref: refs/heads/trunk\tHEAD\n1\tHEAD\n1\trefs/heads/trunk\n\
                      2\trefs/heads/both\n3\trefs/tags/both\n4\trefs/tags/v1\n5\trefs/tags/v1^{}\n\
                      6\trefs/x/refs/heads/odd\n";
        let found = |name: Option<&str>| resolve(listed, name).map(|t| (t.commit, t.kind));
        let branch = |commit: &str, name: &str| Some((commit.into(), Kind::Branch(name.into())));
        let tag = |commit: &str, name: &str| Some((commit.into(), Kind::Tag(name.into())));
        assert_eq!(found(None), branch("1", "trunk"));
        assert_eq!(found(Some("trunk")), branch("1", "trunk"));
        assert_eq!(found(Some("both")), tag("3", "both"));
        assert_eq!(found(Some("v1")), tag("5", "v1"));
        assert_eq!(found(Some("odd")), None);
        assert_eq!(resolve("", None), None);
    }
}
