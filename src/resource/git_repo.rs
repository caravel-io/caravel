//! Checkouts of git repositories.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::{Group, Uid, User};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{
    Ensure, Owner, PATH, as_user, check_path, clean, home_of, need_user, refuse_secret_address,
    refuse_system, refuse_system_at, shell_quote,
};
use super::file::{self, File, refuse_mounts};
use super::selinux::label_all;
use super::{Asked, Context, Resource};
use crate::address::{has_password, is_commit, is_unencrypted};
use crate::command;
use crate::place::Place;
use crate::report::Change;

/// A checkout of a git repository, kept at a branch, tag or commit.
///
/// With a branch, every run asks the server for the latest commit and moves to it. A tag or
/// commit stays where it is, without asking again. Check mode asks too, but downloads nothing.
///
/// If someone changed files that are in git, or made commits that are not on the server, the
/// run stops and says so, unless `force` is set. Files that git does not know, or ignores, are left
/// alone. If a new commit brings a file of the same name, the run stops too. A tag that is moved on the
/// server is not followed.
///
/// Git runs as `owner`, with that user's SSH keys and settings, apart from `core.sshCommand`. It cannot
/// ask for a password, or whether to trust a new server, so put the server in `known_hosts` first. Every
/// user can see the address, so one that holds a secret is an error. If `source` is a folder on this
/// system, git wants it to belong to `owner`.
///
/// If a run is stopped while it writes files, the next one completes the checkout.
///
/// ```lua
/// caravel.core.GitRepo{
///   path   = "/srv/app",
///   source = "https://github.com/example/app.git",
///   ref    = "v1.4.0",
///   owner  = "app",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct GitRepo {
    /// Absolute path of the checkout. The folder it is in must exist.
    pub path: PathBuf,
    /// Whether it should be there. Defaults to `"present"`. `"absent"` deletes the folder with
    /// everything in it. It is an error if there are changes, commits or stashes that exist nowhere else, files that
    /// git does not know or ignores, such as uploads, or a second worktree, unless `force` is set.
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
    /// repository. The files of one that a new commit no longer has are deleted.
    #[serde(default)]
    pub submodules: bool,
    /// Throw away changes made in the checkout, commits that are not on the server, and files that are in
    /// the way of those in a new commit.
    #[serde(default)]
    pub force: bool,
    /// User that owns the checkout and runs git. Defaults to the user running Caravel. Changing
    /// it later is an error: remove the checkout first.
    pub owner: Option<String>,
}

/// What a `GitRepo` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct GitRepoHandle {
    /// The normalized path.
    path: String,
    /// The commit that is checked out; `nil` if there is none.
    commit: Option<String>,
    /// The branch that is checked out; `nil` if it is a tag or a commit.
    branch: Asked<String>,
    /// The tag of the commit that is checked out, such as `"v1.2.0"`; `nil` if it has none. Of several, it is the one in
    /// `ref`, or else the highest version. Whoever can write to the repository chooses it, so do not put it in a command.
    tag: Asked<String>,
}

const QUICK: Duration = Duration::from_secs(120);
const FETCH: Duration = Duration::from_secs(3600);
/// Marks what Caravel checked out, which is then known not to be someone's own work.
const MARK: &str = "refs/caravel/head";

/// The commit that is being checked out. It is there from before the first file is written until all is
/// done, so a run that finds it knows that what looks like edits is an earlier run that was stopped.
const PENDING: &str = "refs/caravel/pending";
/// Setting in the repository: the submodules that git left out, as the repository or the user asks for.
const LEFT_OUT: &str = "caravel.leftout";
/// With more edits than this, do not look for those that are none.
const MANY: usize = 5000;
const OLD_LOCK: Duration = Duration::from_secs(600);
/// Longer output of git can be cut off.
const LONG: usize = 1_000_000;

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
#[derive(Clone)]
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

/// What git calls modified in a checkout or a submodule.
struct Modified {
    git: Git,
    /// From the top of the checkout to `git`: empty, or ending in a slash.
    prefix: String,
    /// Files that someone changed.
    edits: Vec<String>,
    /// Files that are just as git wrote them, but do not fit `.gitattributes`, such as one with the line
    /// endings of Windows and the attribute `text`. Git always calls these modified.
    misfits: Vec<String>,
}

fn all_edits(modified: &[Modified]) -> Vec<String> {
    let paths = modified
        .iter()
        .flat_map(|m| m.edits.iter().map(|e| format!("{}{e}", m.prefix)));
    paths.collect()
}

/// The refs that cannot exist next to `name`, as a ref is a file and `a` would be a folder of `a/b` too.
fn in_the_way<'a>(refs: &'a str, name: &str) -> Vec<&'a str> {
    let below = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'));
    refs.lines()
        .filter(|r| below(r, name) || below(name, r))
        .collect()
}

impl Git {
    fn run(&self, args: &[&str], timeout: Duration) -> Result<command::Output> {
        self.run_program("git", args, timeout)
    }

    /// Run a program in the directory, as the user, so that they cannot lead root elsewhere with a link.
    fn run_program(
        &self,
        program: &str,
        args: &[&str],
        timeout: Duration,
    ) -> Result<command::Output> {
        let mut git = as_user(self.user.as_ref(), program)?;
        // An address or key for the user running Caravel is of no use to another.
        let keep = std::env::vars_os().filter(|(name, _)| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            name.ends_with("_proxy") || (name == "ssh_auth_sock" && self.user.is_none())
        });
        git.args(args)
            .env_clear()
            .envs(keep)
            .env("PATH", PATH)
            .env("HOME", home_of(self.user.as_ref()))
            .env("LC_ALL", "C.UTF-8")
            .env("GIT_TERMINAL_PROMPT", "0")
            // Without it, looking would also write to the index.
            .env("GIT_OPTIONAL_LOCKS", "0")
            // Names of files are names, not patterns.
            .env("GIT_LITERAL_PATHSPECS", "1")
            // Or `init` would follow the settings of the user, and few servers have the other one.
            .env("GIT_DEFAULT_HASH", "sha1")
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

    /// What git calls modified here, without submodules.
    fn modified_here(&self) -> Result<(Vec<String>, Vec<String>)> {
        let status = self.ok(&[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain",
            "--no-renames",
            "--untracked-files=no",
            "--ignore-submodules",
        ])?;
        let path = |l: &str| l.get(3..).map(String::from);
        let edits: Vec<String> = status.lines().filter_map(path).collect();
        // Only in the folder, not staged, and without quotes, which git puts around odd names.
        let candidates: Vec<&str> = status
            .lines()
            .filter_map(|l| l.strip_prefix(" M "))
            .filter(|p| !p.starts_with('"'))
            .collect();
        if candidates.is_empty() || edits.len() > MANY || status.len() > LONG {
            return Ok((edits, vec![]));
        }
        let mut args = vec!["-c", "core.quotePath=false", "diff-files", "--raw"];
        args.extend(["--no-abbrev", "--no-renames", "--"]);
        args.extend(&candidates);
        let raw = self.ok(&args)?;
        let mut args = vec!["hash-object", "--no-filters", "--"];
        args.extend(&candidates);
        let hashes = self.run(&args, QUICK)?;
        if !hashes.status.success() {
            return Ok((edits, vec![])); // such as a file that nobody can read
        }
        let as_written = |path: &str, hash: &str| {
            raw.lines().any(|line| {
                // `:100644 100644 HASH 0000 M<tab>PATH`: the modes and hash that git has, and the mode now.
                let Some((fields, name)) = line.split_once('\t') else {
                    return false;
                };
                let fields: Vec<&str> = fields.trim_start_matches(':').split(' ').collect();
                name == path
                    && matches!(fields[..], [had, has, known, ..] if had == has && known == hash)
            })
        };
        let misfits: Vec<String> = candidates
            .iter()
            .zip(hashes.stdout.lines())
            .filter(|(path, hash)| as_written(path, hash))
            .map(|(path, _)| path.to_string())
            .collect();
        let edits = edits.into_iter().filter(|e| !misfits.contains(e));
        Ok((edits.collect(), misfits))
    }

    /// What git calls modified, here and in the submodules.
    /// Files that git does not know, or ignores, also in submodules. A folder with only such files is one of them.
    fn unknown(&self) -> Result<Vec<String>> {
        let mut all = vec![(String::new(), self.clone())];
        if self.submodules {
            let inside = self.submodules_here()?;
            all.extend(inside.into_iter().map(|(path, git)| (path + "/", git)));
        }
        let mut unknown = vec![];
        for (prefix, git) in all {
            let list = ["-z", "--others", "--directory", "--no-empty-directory"];
            let files = git.ok(&[&["ls-files"][..], &list].concat())?;
            let files = files.split('\0').filter(|file| !file.is_empty());
            unknown.extend(files.map(|file| format!("{prefix}{file}")));
        }
        Ok(unknown)
    }

    fn modified(&self) -> Result<Vec<Modified>> {
        let mut all = vec![(String::new(), self.clone())];
        if self.submodules {
            let inside = self.submodules_here()?;
            all.extend(inside.into_iter().map(|(path, git)| (path + "/", git)));
        }
        let look = |(prefix, git): (String, Git)| {
            let (edits, misfits) = git.modified_here()?;
            Ok(Modified {
                git,
                prefix,
                edits,
                misfits,
            })
        };
        all.into_iter().map(look).collect()
    }

    /// The submodules that are checked out, and theirs, with their path from the top. The outer ones come first.
    fn submodules_here(&self) -> Result<Vec<(String, Git)>> {
        // The path comes from the repository, so it must never become a part of a script.
        let script = r#"printf '%s\n' "$displaypath""#;
        let listed = self.ok(&["submodule", "--quiet", "foreach", "--recursive", script])?;
        let submodule = |path: &str| {
            let inside = Path::new(path);
            let normal = |c| matches!(c, std::path::Component::Normal(_));
            if path.is_empty() || !inside.components().all(normal) {
                bail!("cannot handle a submodule at {path:?}");
            }
            let cwd = self.cwd.join(inside);
            if !cwd.join(".git").exists() {
                bail!("cannot handle a submodule with a newline in its path, near {path:?}");
            }
            Ok((
                path.to_string(),
                Git {
                    cwd,
                    submodules: false,
                    ..self.clone()
                },
            ))
        };
        listed.lines().map(submodule).collect()
    }

    /// Take the misfits away, so that git does not see them as changes that a checkout would lose.
    fn hide(&self, misfits: &[String]) -> Result<()> {
        if misfits.is_empty() {
            return Ok(());
        }
        let mut args = vec!["-f", "--"];
        args.extend(misfits.iter().map(String::as_str));
        let output = self.run_program("rm", &args, QUICK)?;
        if !output.status.success() {
            bail!("removing files failed: {}", output.explain());
        }
        Ok(())
    }

    /// Bring back those that are still part of the checkout.
    fn unhide(&self, misfits: &[String]) -> Result<()> {
        if misfits.is_empty() || !self.cwd.join(".git").exists() {
            return Ok(());
        }
        let mut args = vec!["-c", "core.quotePath=false", "ls-files", "--deleted", "--"];
        args.extend(misfits.iter().map(String::as_str));
        let missing = self.ok(&args)?;
        if missing.is_empty() {
            return Ok(());
        }
        let mut args = vec!["checkout", "--quiet", "--"];
        args.extend(missing.lines());
        self.ok(&args)?;
        Ok(())
    }

    /// Delete the refs that are in the way of `name`.
    fn make_room(&self, name: &str) -> Result<()> {
        let refs = self.ok(&["for-each-ref", "--format=%(refname)"])?;
        for old in in_the_way(&refs, name) {
            self.ok(&["update-ref", "-d", old])?;
        }
        Ok(())
    }

    /// Whether an earlier run was stopped during a checkout.
    fn is_pending(&self) -> Result<bool> {
        Ok(self.commit(PENDING)?.is_some())
    }

    fn done(&self) -> Result<()> {
        if self.is_pending()? {
            self.ok(&["update-ref", "-d", PENDING])?;
        }
        Ok(())
    }

    /// Remove the lock that a git leaves behind that was killed. Only an old one, as that git can still be busy.
    fn remove_old_lock(&self) -> Result<()> {
        let lock = ".git/index.lock";
        let age = fs::symlink_metadata(self.cwd.join(lock))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|time| time.elapsed().ok());
        if age.is_some_and(|age| age > OLD_LOCK) {
            self.run_program("rm", &["-f", "--", lock], QUICK)?;
        }
        Ok(())
    }

    /// The submodules that are not checked out, as git lists them.
    fn left_out(status: &str) -> String {
        let missing = status.lines().filter(|l| l.starts_with('-'));
        missing.collect::<Vec<_>>().join("; ")
    }

    /// Whether every submodule is there, at the commit that the checkout asks for.
    fn has_submodules(&self) -> Result<bool> {
        let status = self.ok(&["submodule", "status", "--recursive"])?;
        if status.lines().any(|l| !l.starts_with([' ', '-'])) {
            return Ok(false);
        }
        let known = self.run(&["config", "--get", LEFT_OUT], QUICK)?;
        Ok(known.stdout.trim_end() == Self::left_out(&status))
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

    /// Whether there are commits that exist nowhere else: in `HEAD` and `branch`, which is what an update
    /// moves away from, or with `all`, in any branch or stash.
    fn has_own_commits(&self, branch: Option<&str>, all: bool) -> Result<bool> {
        let branch = branch.map(|b| format!("refs/heads/{b}"));
        let mut args = vec!["rev-list", "--max-count=1"];
        let stash = all.then_some("refs/stash");
        for name in ["HEAD"].into_iter().chain(branch.as_deref()).chain(stash) {
            if self.commit(name)?.is_some() {
                args.push(name);
            }
        }
        if all {
            args.push("--branches");
        }
        if args.len() > 2 {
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
        }
        if self.submodules {
            for (_, git) in self.submodules_here()? {
                if git.has_own_commits(None, all)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Delete the submodules that `commit` does not have, apart from files that git does not know. Otherwise git
    /// leaves them, and they are in the way of files at that path.
    fn drop_submodules(&self, commit: &str, force: bool) -> Result<()> {
        let mut gone: Vec<(String, Git)> = vec![];
        for (path, git) in self.submodules_here()? {
            let nested = gone
                .iter()
                .any(|(outer, _)| Path::new(&path).starts_with(outer));
            // One of a submodule that stays is handled by git.
            let direct = self.ok(&["ls-files", "--stage", "--", &path])?;
            if nested || direct.starts_with("160000 ") {
                let still = self.ok(&["ls-tree", commit, "--", &path])?;
                if nested || !still.starts_with("160000 ") {
                    gone.push((path, git));
                }
            }
        }
        for (path, git) in &gone {
            if !force && git.has_own_commits(None, true)? {
                bail!(
                    "the submodule {path} is not in the new commit, and has commits that are not on \
                     the server; push them, or set force = true to lose them"
                );
            }
        }
        // The inner ones first.
        for (path, git) in gone.iter().rev() {
            let empty = git.ok(&["hash-object", "-t", "tree", "/dev/null"])?;
            git.ok(&["read-tree", "--reset", "-u", empty.trim()])?;
            if git.cwd.join(".git").is_file() {
                git.run_program("rm", &["-f", "--", ".git"], QUICK)?;
            }
            // It stays if it holds files that git does not know.
            self.run_program("rmdir", &["--", path], QUICK)?;
        }
        Ok(())
    }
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
        self.owner.as_deref().map(need_user).transpose()
    }

    fn ssh(&self) -> String {
        let mut ssh = "ssh -o BatchMode=yes".to_string();
        if let Some(key) = &self.ssh_key {
            // Git runs this with a shell.
            let key = shell_quote(&key.display().to_string().replace('%', "%%"));
            ssh += &format!(" -o IdentitiesOnly=yes -i {key}");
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

    /// Who reads what a handle says. Git refuses to look into the checkout of somebody else, also for root.
    fn reader(&self, place: &Place) -> Result<Option<User>> {
        if self.owner.is_some() {
            return self.user();
        }
        let uid = Uid::from_raw(place.lstat()?.context("it went away")?.uid());
        if uid == Uid::effective() {
            return Ok(None);
        }
        let path = place.declared().display();
        let Some(user) = User::from_uid(uid)? else {
            bail!("{path} cannot be read, as its owner, {uid}, is not a user");
        };
        if !Uid::effective().is_root() {
            bail!(
                "{path} belongs to {}, so only they and root can read it",
                user.name
            );
        }
        Ok(Some(user))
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
        if is_checkout(place)? {
            return Ok(true);
        }
        if fs::read_dir(place.path()?)?.next().is_some() {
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
            // A tag is checked out without a branch. Someone could have made one with the name of the branch.
            && !git.run(&["symbolic-ref", "--quiet", "HEAD"], QUICK)?.status.success()
            && git.commit(&format!("refs/tags/{name}"))?.as_ref() == Some(head)
        {
            return Ok(Target {
                commit: head.clone(),
                kind: Kind::Tag(name.clone()),
            });
        }
        let mut target = self.target(git)?;
        if target.kind == Kind::Commit
            && let Some(commit) = git.commit(&target.commit)?
        {
            target.commit = commit; // an annotated tag has a hash of its own
        }
        Ok(target)
    }

    fn refuse_loss(&self, git: &Git, branch: Option<&str>) -> Result<()> {
        if !self.force && git.has_own_commits(branch, false)? {
            bail!(
                "{} has commits that are not on the server; push them, or set force = true to \
                 lose them",
                clean(&self.path).display()
            );
        }
        Ok(())
    }

    /// What git calls modified. After an update that was stopped, none of it is taken for an edit.
    fn modified(&self, git: &Git, pending: bool) -> Result<Vec<Modified>> {
        let modified = git.modified().with_context(|| {
            format!(
                "git cannot read {}; if it is damaged, delete it, and Caravel makes it again",
                clean(&self.path).display()
            )
        })?;
        if !pending {
            self.refuse_edits(&all_edits(&modified))?;
        }
        Ok(modified)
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
        // Also if the path leads there by a link.
        refuse_system_at(place.declared())?;
        if Self::exists(place)? && !self.force {
            let git = self.inside(place, Self::owner_of(place)?)?;
            self.modified(&git, git.is_pending()?)?;
            let path = clean(&self.path);
            if git.has_own_commits(None, true)? {
                bail!(
                    "{} has commits that are not on the server, on some branch or in a stash; push \
                     them, or set force = true to lose them",
                    path.display()
                );
            }
            let unknown = git.unknown()?;
            if !unknown.is_empty() {
                let more = match unknown.len() {
                    0..=5 => String::new(),
                    all => format!(" and {} more", all - 5),
                };
                bail!(
                    "{} has files that are not in git: {}{more}; move them away, or set force = true to delete them",
                    path.display(),
                    unknown[..unknown.len().min(5)].join(", ")
                );
            }
            let worktrees = git.ok(&["worktree", "list", "--porcelain"])?;
            if worktrees
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count()
                > 1
            {
                bail!(
                    "{} has more worktrees, see git worktree list; remove them, or set force = true",
                    path.display()
                );
            }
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
        // From the address itself: `origin` can still be the old one. And submodules can have moved too.
        let source = self.source()?;
        let fetch = |what: &str| {
            let mut args = vec!["fetch", "--quiet", "--no-recurse-submodules"];
            args.extend(depth);
            if what.contains('*') {
                args.push("--prune");
            }
            args.extend(["--", source, what]);
            git.ok_within(&args, FETCH)
        };
        let known = |name: &str| -> Result<String> {
            git.commit(name)?
                .with_context(|| format!("the server has no commit {}", target.commit))
        };
        match &target.kind {
            Kind::Branch(name) => {
                let here = format!("refs/remotes/origin/{name}");
                git.make_room(&here)?;
                fetch(&format!("+refs/heads/{name}:{here}"))?;
                known(&here)
            }
            Kind::Tag(name) => {
                let tag = format!("refs/tags/{name}");
                git.make_room(&tag)?;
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

    fn update_submodules(&self, git: &Git, force: bool) -> Result<()> {
        // Their addresses can have changed.
        git.ok(&["submodule", "--quiet", "sync", "--recursive"])?;
        let mut args = vec!["submodule", "--quiet", "update", "--init", "--recursive"];
        if self.shallow {
            args.extend(["--depth", "1"]);
        }
        if force {
            args.push("--force");
        }
        git.ok_within(&args, FETCH)?;
        for (_, submodule) in git.submodules_here()? {
            submodule.ok(&["update-ref", MARK, "HEAD"])?;
        }
        let status = git.ok(&["submodule", "status", "--recursive"])?;
        git.ok(&["config", LEFT_OUT, &Git::left_out(&status)])?;
        Ok(())
    }

    fn update(&self, git: &Git, new: bool) -> Result<()> {
        let source = self.source()?;
        let mut target = None;
        if new {
            // Before there is a repository, as git compares the kinds of hashes.
            let found = self.target(&self.outside(git.user.clone()))?;
            let mut args = vec!["init", "--quiet"];
            if found.commit.len() == 64 {
                args.push("--object-format=sha256");
            }
            git.ok(&args)?;
            target = Some(found);
        }
        let origin = git.origin()?;
        if origin.is_none() {
            git.ok(&["remote", "add", "origin", source])?;
        }
        let moved = origin.is_some_and(|o| o != source);
        let pending = git.is_pending()?;
        if pending {
            git.remove_old_lock()?;
        }
        let head = git.commit("HEAD")?;
        let target = match target {
            Some(target) => target,
            None => self.target_from(git, head.as_ref(), moved)?,
        };
        let branch = match &target.kind {
            Kind::Branch(name) => Some(name.as_str()),
            _ => None,
        };
        let there = head.as_ref() == Some(&target.commit);
        let submodules = self.submodules && (pending || !(there && git.has_submodules()?));
        if !there || submodules {
            self.refuse_loss(git, branch)?;
        }
        let modified = self.modified(git, pending)?;
        let edited = modified.iter().any(|m| !m.edits.is_empty());
        let force = self.force || pending;
        if pending || !there || edited || !self.shallow && git.is_shallow()? {
            self.check_out(git, &target, branch, new, force, &modified)?;
        }
        if moved {
            // Not before, or a download that fails would leave the files of one address under the other.
            git.ok(&["remote", "set-url", "origin", source])?;
        }
        if submodules || self.submodules && edited {
            git.ok(&["update-ref", PENDING, "HEAD"])?;
            for inside in modified.iter().filter(|m| !m.prefix.is_empty()) {
                if inside.git.cwd.join(".git").exists() {
                    inside.git.hide(&inside.misfits)?;
                }
            }
            let result = self.update_submodules(git, force);
            for inside in modified.iter().filter(|m| !m.prefix.is_empty()) {
                inside.git.unhide(&inside.misfits)?;
            }
            result?;
        }
        Ok(())
    }

    fn check_out(
        &self,
        git: &Git,
        target: &Target,
        branch: Option<&str>,
        new: bool,
        force: bool,
        modified: &[Modified],
    ) -> Result<()> {
        let commit = self.fetch(git, target, new)?;
        if let Some(name) = branch {
            self.make_room_for(git, name)?;
        }
        let mut args = vec!["checkout", "--quiet"];
        // Without it, git overwrites files that it ignores.
        args.push(if force {
            "--force"
        } else {
            "--no-overwrite-ignore"
        });
        let upstream = format!("refs/remotes/origin/{}", branch.unwrap_or_default());
        match branch {
            Some(name) => args.extend(["-B", name, &upstream]),
            None => args.extend(["--detach", &commit]),
        }
        args.push("--");

        let was_pending = git.is_pending()?;
        git.ok(&["update-ref", PENDING, &commit])?;
        if self.submodules && !new {
            git.drop_submodules(&commit, force)?;
        }
        let misfits = modified.iter().find(|m| m.prefix.is_empty());
        let misfits = misfits.map(|m| m.misfits.as_slice()).unwrap_or_default();
        git.hide(misfits)?;
        let output = git.run(&args, FETCH)?;
        git.unhide(misfits)?;
        if !output.status.success() {
            // Git looks for these before it writes anything, so there is nothing to complete. To force it in the
            // next run would delete the files of someone.
            let refused = ["would be overwritten", "would be removed", "would lose"];
            if !was_pending && refused.iter().any(|r| output.stderr.contains(r)) {
                git.done()?;
            }
            bail!("git checkout failed: {}", output.explain());
        }
        git.ok(&["update-ref", MARK, "HEAD"])?;
        Ok(())
    }

    /// Delete old branches that are in the way of the branch `name`, such as `a` for `a/b`.
    fn make_room_for(&self, git: &Git, name: &str) -> Result<()> {
        let refs = git.ok(&["for-each-ref", "--format=%(refname)", "refs/heads"])?;
        let old = in_the_way(&refs, &format!("refs/heads/{name}")).join("\n");
        for branch in old.lines().filter_map(|r| r.strip_prefix("refs/heads/")) {
            if !self.force && git.has_own_commits(Some(branch), false)? {
                bail!(
                    "the branch {branch:?} is in the way of {name:?}, and has commits that are not on \
                     the server; push them, or set force = true to lose them"
                );
            }
        }
        if !old.is_empty() {
            // It can be the current one. This changes no files.
            if let Some(head) = git.commit("HEAD")? {
                git.ok(&["update-ref", "--no-deref", "HEAD", &head])?;
            }
            git.make_room(&format!("refs/heads/{name}"))?;
        }
        Ok(())
    }
}

/// Whether git made the folder.
fn is_checkout(place: &Place) -> Result<bool> {
    let git = place.path()?.join(".git");
    Ok(fs::symlink_metadata(git).is_ok_and(|m| m.is_dir()))
}

impl Resource for GitRepo {
    const TYPE: &'static str = "GitRepo";
    const NAMED_BY: &'static [&'static str] = &["path"];
    // Never asked: with `absent`, there would be nothing to read.
    fn get_with() -> Option<Value> {
        Some(json!({ "source": "https://localhost/" }))
    }
    type Handle = GitRepoHandle;

    fn name(&self) -> String {
        clean(&self.path).display().to_string()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => vec![clean(&self.path)],
        }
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
            // Some keep all of `/etc` in git.
            return refuse_system(&clean(&self.path));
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
        if has_password(source) {
            bail!(
                "every user can see the address of a repository, so it must not hold a password; use \
                 an SSH key, or put the password in ~/.git-credentials of the owner"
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
            if ["http://", "https://", "/"]
                .iter()
                .any(|p| source.starts_with(p))
            {
                bail!("ssh_key needs an SSH address, such as \"git@github.com:example/app.git\"");
            }
        }
        if is_unencrypted(source) && !self.reference.as_deref().is_some_and(is_commit) {
            bail!(
                "anyone on the network could change what {source} sends; use https:// or ssh, or \
                 set ref to a full commit"
            );
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        refuse_secret_address(
            ctx,
            "a repository",
            "use an SSH key, or put the password in ~/.git-credentials of the owner",
        )?;
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Absent && place.lstat()?.is_none() {
            return Ok(vec![]);
        }
        if self.ensure == Ensure::Present {
            ctx.files.claim(&place)?;
        }
        if !installed() {
            if ctx.may_be_supplied() {
                // Of a checkout that is there, only git can tell what would change.
                let (old, new) = match self.ensure {
                    Ensure::Absent => (json!("present"), json!("absent")),
                    Ensure::Present if place.lstat()?.is_none() => {
                        (json!("absent"), json!("present"))
                    }
                    Ensure::Present => (Value::Null, Value::Null),
                };
                return Ok(vec![Change::new("ensure", old, new)]);
            }
            bail!("git is not installed; declare the package \"git\" first");
        }
        let source = match self.ensure {
            Ensure::Absent => return self.check_absent(&place),
            Ensure::Present => self.source()?,
        };
        if let Some(key) = self.ssh_key.as_ref().filter(|k| !k.exists())
            && !ctx.may_be_supplied()
        {
            bail!(
                "the ssh_key {} does not exist; declare a File first",
                key.display()
            );
        }
        if !Self::exists(&place)? {
            ctx.need(place.parent())?;
            let target = self.user().and_then(|u| self.target(&self.outside(u)));
            // An earlier step may create the user, or their key.
            let commit = ctx.need(target)?.map(|target| target.commit);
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
        let pending = git.is_pending()?;
        let edits = all_edits(&self.modified(&git, pending)?);
        if pending {
            changes.push(Change::new("checkout", "interrupted", "completed"));
        } else if !edits.is_empty() {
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

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Absent {
            Self::delete(&place)?;
            return Ok(());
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
                owner: self.owner.clone().map(Owner::from),
                group: group.map(Owner::from),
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
        result?;
        // Files get the label of the folder they are in, but some names have another, such as a
        // folder `logs` of a website.
        label_all(place.declared(), self.user()?.as_ref())?;
        // Last, so that a run that ends before this still owes what on_change asks for.
        self.inside(&place, self.user()?)?.done()?;
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        let place = Place::find(&clean(&self.path))?;
        if place.lstat()?.is_some() && !is_checkout(&place)? {
            bail!("{} is not a git checkout", self.path.display());
        }
        Ok(place.lstat()?.is_some())
    }

    fn state(&self) -> Result<Self::Handle> {
        let mut handle = GitRepoHandle {
            path: clean(&self.path).display().to_string(),
            commit: None,
            branch: Asked::default(),
            tag: Asked::default(),
        };
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Present && installed() && is_checkout(&place)? {
            handle.commit = self.inside(&place, self.reader(&place)?)?.commit("HEAD")?;
        }
        Ok(handle)
    }

    fn read(&self, property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        let place = Place::find(&clean(&self.path))?;
        if self.ensure == Ensure::Absent || !installed() || !Self::exists(&place)? {
            return Ok(Value::Null);
        }
        let git = self.inside(&place, self.reader(&place)?)?;
        if property == "branch" {
            let output = git.run(&["symbolic-ref", "--quiet", "--short", "HEAD"], QUICK)?;
            let found = output
                .status
                .success()
                .then(|| output.stdout.trim().to_string());
            return Ok(found.into());
        }
        if git.commit("HEAD")?.is_none() {
            return Ok(Value::Null);
        }
        let tags = git.ok(&["tag", "--points-at", "HEAD", "--sort=-version:refname"])?;
        let wanted = tags
            .lines()
            .find(|tag| Some(*tag) == self.reference.as_deref());
        Ok(wanted.or_else(|| tags.lines().next()).into())
    }

    fn stays(_property: &str, change: &Change) -> bool {
        ["edits", "submodules", "shallow"].contains(&&*change.property)
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::example;
    use super::*;

    fn repo(parameters: Value) -> Result<GitRepo> {
        example(json!({ "path": "/srv/app" }), parameters)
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
