//! `caravel module publish`: send a version of a module to a `caravel-server`, push its tag to the git repository, or both.
//!
//! The order makes that nothing has to be undone: whatever can be checked is checked first, then the server gets the version, and
//! then the repository gets the tag. If one of these fails, the same command does the rest.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::address::without_password;
use caravel_protocol::module::{CARGO, check_name, check_tag};
use caravel_protocol::package;
use caravel_protocol::release::{encode, website};
use clap::Args;

use super::{TokenFile, built, check_own_name, check_unchanged, named, say_hashes};
use crate::module::build::{RELEASED, System};
use crate::module::git::git;
use crate::module::{build, hosted};
use crate::project::{CONFIG_FILE, module_programs, module_server};
use crate::uplink::access;
use crate::uplink::modules::Connection;

pub const HELP: &str = "Publish a version of a module: on a caravel-server, on GitHub or GitLab, or on both.

It builds the module and writes its pages, and fails if a file that belongs in git was out of date or is not
committed. Then it does these two, or the one of them that there is:

- It sends the module to the server that --server or `server` below [module] in Caravel.toml names. The server
  gets the files that are in git, without hidden ones, and the binaries for linux-x86_64 and linux-aarch64.
  Everyone who may read modules on the server, and every host, can read all of it, so a module must not hold
  secrets. This needs an access token that may publish the module, from
  `caravel-server tokens add ci --publish apache`.
- It pushes the tag to the remote of the git repository. On GitHub and GitLab, the workflow of `caravel init --ci`
  then builds the binaries of a module in Rust, and publishes them as a release.

The tag is made on the commit that is checked out. If it is there already, it must be on that commit. Only the tag
is pushed, never a branch, so push the commit first. Git cannot ask for a password meanwhile.

A version stays what it is: other files or another commit under the same tag are refused. If something fails
halfway, the same command does the rest.";

/// What the workflow that publishes binaries runs.
const RELEASING: &str = "module build --release";

#[derive(Args)]
pub struct Options {
    /// A module listed in Caravel.toml. Defaults to the module you are in
    module: Option<String>,
    /// The server, instead of the one in [module] in Caravel.toml. Add the port if it is not 9140, as in host:8440
    #[arg(long, value_name = "HOST")]
    server: Option<String>,
    /// What to call this version, such as v1.2.0
    #[arg(long)]
    tag: String,
    /// Another kind of system that its binaries in Rust on the server should run on
    #[arg(long = "for", value_name = "SYSTEM")]
    systems: Vec<System>,
    #[command(flatten)]
    token: TokenFile,
}

/// The git repository that a module is in.
struct Repository<'a> {
    folder: &'a Path,
    tag: &'a str,
    /// What is checked out.
    commit: String,
    /// Whether it is the module's own. In that of a project, a tag would be about all of the project.
    own: bool,
    tagged: bool,
}

/// Where a repository is pushed to.
struct Remote {
    name: String,
    /// What git uses, which may have passwords in it.
    addresses: Vec<String>,
    website: Option<String>,
    /// Whether it has the tag, on the same commit.
    tagged: bool,
}

/// The commit in what `ls-remote` or `for-each-ref` print. A tag with a message is an object of its own, and the commit is
/// then the one of `^{}`.
fn commit_of(tag: &str, listed: &str) -> Option<String> {
    let find = |name: &str| {
        let mut lines = listed.lines().filter_map(|line| line.split_once('\t'));
        lines.find(|(_, found)| *found == name).map(|(id, _)| id)
    };
    let name = format!("refs/tags/{tag}");
    find(&format!("{name}^{{}}"))
        .or_else(|| find(&name))
        .map(String::from)
}

impl<'a> Repository<'a> {
    /// `None` for a folder without git.
    fn of(folder: &'a Path, tag: &'a str) -> Result<Option<Self>> {
        if !folder.ancestors().any(|above| above.join(".git").exists()) {
            return Ok(None);
        }
        let own = git(folder, &["rev-parse", "--show-prefix"])?
            .trim()
            .is_empty();
        let mut repository = Self {
            folder,
            tag,
            commit: String::new(),
            own,
            tagged: false,
        };
        repository.commit = (repository.commit_at("HEAD")?)
            .context("nothing is committed yet in the repository of the module")?;
        if let Some(tagged) = repository.commit_at(&format!("refs/tags/{tag}"))? {
            repository.check(&tagged, "")?;
            repository.tagged = true;
        }
        Ok(Some(repository))
    }

    fn commit_at(&self, name: &str) -> Result<Option<String>> {
        let name = format!("{name}^{{commit}}");
        let found = crate::command::git(self.folder, &["rev-parse", "--verify", "--quiet", &name])?;
        Ok(found.map(|id| id.trim().to_string()))
    }

    /// A tag and a version that are not the same code would mislead everyone who looks up what hosts run.
    fn check(&self, tagged: &str, place: &str) -> Result<()> {
        if tagged != self.commit {
            let tag = self.tag;
            bail!("the tag {tag} is on another commit{place} than the one that is checked out");
        }
        Ok(())
    }

    /// The value of a setting of git, if it has one.
    fn setting(&self, name: &str) -> Result<Option<String>> {
        let value = crate::command::git(self.folder, &["config", "--get", name])?;
        Ok(value.map(|text| text.trim_end_matches('\n').to_string()))
    }

    fn branch(&self) -> Result<Option<String>> {
        let branch = ["symbolic-ref", "--quiet", "--short", "HEAD"];
        let branch = crate::command::git(self.folder, &branch)?;
        Ok(branch.map(|text| text.trim().to_string()))
    }

    /// The one that `git push` would use, else `origin`, else the only one.
    fn remote(&self) -> Result<Option<Remote>> {
        if !self.own {
            return Ok(None);
        }
        let listed = git(self.folder, &["remote"])?;
        let names: Vec<&str> = listed.lines().collect();
        if names.is_empty() {
            return Ok(None);
        }
        let mut wanted = vec![];
        let branch = self.branch()?;
        if let Some(branch) = &branch {
            wanted.push(self.setting(&format!("branch.{branch}.pushRemote"))?);
        }
        wanted.push(self.setting("remote.pushDefault")?);
        if let Some(branch) = &branch {
            wanted.push(self.setting(&format!("branch.{branch}.remote"))?);
        }
        let mut wanted = wanted.into_iter().flatten().chain(["origin".into()]);
        let name = match wanted.find(|name| names.contains(&&**name)) {
            Some(name) => name,
            None if names.len() == 1 => names[0].to_string(),
            None => bail!(
                "the repository has several remotes, {}; say which one gets the tag, with `git config remote.pushDefault NAME`",
                names.join(", ")
            ),
        };
        let mut addresses = vec![];
        for which in ["--push", "--all"] {
            let found = git(self.folder, &["remote", "get-url", which, "--", &name])?;
            addresses.extend(found.lines().map(String::from));
        }
        let mut remote = Remote {
            website: addresses.first().and_then(|address| website(address)),
            name,
            addresses,
            tagged: false,
        };
        let tag = format!("refs/tags/{}", self.tag);
        let listed = remote.git(
            self.folder,
            &[
                "ls-remote",
                "--",
                &remote.name,
                &tag,
                &format!("{tag}^{{}}"),
            ],
        )?;
        if let Some(tagged) = commit_of(self.tag, &listed) {
            self.check(&tagged, &format!(" on {}", remote.name))?;
            remote.tagged = true;
        }
        Ok(Some(remote))
    }

    /// Refuse a commit that the remote does not know: with the tag alone, it would be on no branch there.
    fn check_pushed(&self, remote: &Remote) -> Result<()> {
        let name = &remote.name;
        let listed = git(
            self.folder,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "--contains",
                &self.commit,
                &format!("refs/remotes/{name}/"),
            ],
        )?;
        if !remote.tagged && listed.trim().is_empty() {
            let branch = self.branch()?.unwrap_or_else(|| "BRANCH".into());
            bail!(
                "the commit that is checked out is not on a branch of {name} yet; push it with `git push {name} {branch}`"
            );
        }
        Ok(())
    }

    /// The workflow in the commit that publishes the binaries for a tag.
    fn workflow(&self, host: Host) -> Result<Option<String>> {
        let place = match host {
            Host::Github => ".github/workflows",
            Host::Gitlab => ".gitlab-ci.yml",
        };
        let find = ["grep", "--name-only", "--fixed-strings", "-e", RELEASING];
        let find = [&find[..], &[&self.commit, "--", place]].concat();
        let found = crate::command::git(self.folder, &find)?.unwrap_or_default();
        let file = found
            .lines()
            .next()
            .and_then(|line| line.rsplit('/').next());
        Ok(file.map(String::from))
    }

    /// Make the tag here, if it is not there. Returns whether it did.
    fn make_tag(&mut self) -> Result<bool> {
        if self.tagged {
            return Ok(false);
        }
        // Someone whose git signs all tags would be asked for a message. They can make the tag themselves before.
        let plain = ["-c", "tag.gpgSign=false", "tag", "--", self.tag];
        git(self.folder, &[&plain[..], &[&self.commit]].concat())?;
        self.tagged = true;
        Ok(true)
    }

    /// Push the tag and nothing else, whatever the settings of git add to a push. Without force, so that a tag which
    /// somebody pushed meanwhile stays.
    fn push(&self, remote: &Remote) -> Result<()> {
        let tag = format!("refs/tags/{}", self.tag);
        let from = if self.tagged { &tag } else { &self.commit };
        let what = format!("{from}:{tag}");
        let only = [
            "push",
            "--quiet",
            "--no-follow-tags",
            "--no-recurse-submodules",
        ];
        let push = [&only[..], &["--", &remote.name, &what]].concat();
        remote.git(self.folder, &push)?;
        Ok(())
    }
}

/// The hosts of git whose releases Caravel knows.
#[derive(Clone, Copy)]
enum Host {
    Github,
    Gitlab,
}

impl Remote {
    /// Run git with this remote. Its messages can have the address in them.
    fn git(&self, folder: &Path, args: &[&str]) -> Result<String> {
        git(folder, args).map_err(|e| {
            let text = format!("{e:#}");
            let text = (self.addresses.iter()).fold(text, |t, address| without_password(&t, address));
            anyhow::anyhow!(
                "{text}\n(git cannot ask for a password here; if it needs one, use an SSH agent or a credential helper)"
            )
        })
    }

    fn host(&self) -> Option<Host> {
        let host = self.website.as_ref()?.split('/').nth(2)?;
        match host {
            "github.com" => Some(Host::Github),
            _ if host.contains("gitlab") => Some(Host::Gitlab),
            _ => None,
        }
    }

    /// Where to look at the release that a workflow makes, or at the tag.
    fn say_where(&self, tag: &str, workflow: Option<&str>) {
        let (Some(site), Some(host)) = (&self.website, self.host()) else {
            return;
        };
        let tag = encode(tag);
        match (host, workflow) {
            (Host::Github, Some(file)) => say!(
                "  its workflow builds the binaries and publishes them: {site}/actions/workflows/{}",
                encode(file)
            ),
            (Host::Gitlab, Some(_)) => {
                say!("  its pipeline builds the binaries and publishes them: {site}/-/pipelines");
            }
            (Host::Github, None) => say!("  {site}/releases/tag/{tag}"),
            (Host::Gitlab, None) => say!("  {site}/-/tags/{tag}"),
        }
    }
}

/// Refuse a tag without binaries, which nobody could use.
fn check_release(name: &str, tag: &str, host: Option<Host>, workflow: Option<&str>) -> Result<()> {
    let ci = match host {
        None => bail!(
            "{name} has code in Rust, and hosts would not find its binaries: publish it on a caravel-server, or set \
             `artifacts` in [module] in {CONFIG_FILE}"
        ),
        Some(Host::Github) => "github",
        Some(Host::Gitlab) => "gitlab",
    };
    if workflow.is_none() {
        bail!(
            "{name} has code in Rust, and no workflow in this commit builds its binaries for a release; `caravel init --ci {ci}` writes one"
        );
    }
    if !tag.starts_with('v') {
        bail!("the workflow of a release only runs for tags that begin with v, such as v{tag}");
    }
    Ok(())
}

pub fn run(options: Options) -> Result<bool> {
    let Options {
        module,
        server,
        tag,
        mut systems,
        token,
    } = options;
    access::use_token_file(token.token_file);
    let (modules, name) = named(module)?;
    check_name(&name)?;
    check_tag(&tag)?;
    let folder = (modules.folder(&name)?)
        .with_context(|| format!("there is no module {name:?} in {CONFIG_FILE}"))?
        .canonicalize()?;
    check_own_name(&folder, &name)?;
    let to = match server {
        Some(server) => Some(server),
        None => module_server(&folder)?,
    };
    let to = to
        .map(|server| hosted::Pin::new(server, tag.clone()))
        .transpose()?;
    let in_rust = folder.join(CARGO).is_file();

    let mut repository = Repository::of(&folder, &tag)?;
    let remote = match &repository {
        Some(repository) => repository.remote()?,
        None => None,
    };
    let mut workflow = None;
    if let (Some(repository), Some(remote)) = (&repository, &remote) {
        repository.check_pushed(remote)?;
        if let Some(host) = remote.host().filter(|_| in_rust) {
            workflow = repository.workflow(host)?;
        }
        if in_rust && to.is_none() && module_programs(&folder)?.is_none() {
            check_release(&name, &tag, remote.host(), workflow.as_deref())?;
        }
    }
    if to.is_none() && remote.is_none() {
        let own = repository.as_ref().is_none_or(|r| r.own);
        bail!(
            "there is nowhere to publish {name}: name a caravel-server with --server, or as `server` in [module] in the module's \
             {CONFIG_FILE}, or {}",
            match own {
                true => "give its git repository a remote",
                false => "give the module a git repository of its own, with a remote",
            }
        );
    }
    if to.is_none() && !systems.is_empty() {
        bail!(
            "--for is about the binaries on a caravel-server; those of a release come from its workflow"
        );
    }

    // First, as compiling takes a while.
    let connection = match &to {
        Some(to) => Some(Connection::with_token(&hosted::server_at(&to.server)?)?),
        None => None,
    };
    if in_rust && to.is_some() {
        systems.extend(RELEASED);
    }
    let (module, changed) = built(&modules, &name, &systems)?;
    check_unchanged(&changed)?;
    if module.kinds().is_empty() {
        bail!("{name} has no resources yet");
    }
    if let (Some(to), Some(connection)) = (&to, &connection) {
        if in_rust {
            build::release(&name, &module.base, &systems)?;
        }
        let version = package::version(&name, &to.tag, &module.base)?;
        check_same_commit(repository.as_ref())?;
        let artifacts: Vec<PathBuf> = version.artifacts.into_values().collect();
        match connection.publish(&version.module, &version.code, &artifacts)? {
            true => say!("published {} on {}", version.module, to.server),
            false => say!("unchanged: {} on {}", version.module, to.server),
        }
        say_hashes(&hosted::Locked::of(&version.module, &to.server));
    } else {
        // Refuses what is not committed, and a key that is in the module by mistake.
        package::files_of(&module.base)?;
        check_same_commit(repository.as_ref())?;
    }

    let Some(repository) = repository.as_mut().filter(|r| r.own) else {
        return Ok(true);
    };
    // The server has this commit now, whatever happens to the push.
    if to.is_some() && repository.make_tag()? && remote.is_none() {
        say!("made the tag {tag} in git");
    }
    let Some(remote) = remote else {
        return Ok(true);
    };
    if remote.tagged {
        say!("unchanged: the tag {tag} on {}", remote.name);
    } else {
        repository.push(&remote).with_context(|| match &to {
            Some(to) => format!(
                "{name} {tag} is on {}, but {} did not get the tag, which the same command tries again",
                to.server, remote.name
            ),
            None => format!("{} did not get the tag {tag}", remote.name),
        })?;
        say!("pushed the tag {tag} to {}", remote.name);
    }
    remote.say_where(&tag, workflow.as_deref());
    repository.make_tag()?;
    Ok(true)
}

/// Compiling takes minutes, in which somebody could commit something else.
fn check_same_commit(repository: Option<&Repository>) -> Result<()> {
    if let Some(repository) = repository
        && repository.commit_at("HEAD")?.as_ref() != Some(&repository.commit)
    {
        bail!("another commit was checked out meanwhile, so nothing was published");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commit_of_a_tag() {
        let listed = "aa\trefs/other/refs/tags/v1\nbb\trefs/tags/v1\ncc\trefs/tags/v1^{}\n";
        assert_eq!(commit_of("v1", listed).as_deref(), Some("cc"));
        assert_eq!(commit_of("v1", "bb\trefs/tags/v1\n").as_deref(), Some("bb"));
        assert_eq!(commit_of("v2", listed), None);
    }

    #[test]
    fn passwords_of_a_remote_stay_out_of_errors() {
        let address = "https://anne:hunter2@127.0.0.1:1/web.git";
        let remote = Remote {
            name: address.into(),
            addresses: vec![address.into()],
            website: None,
            tagged: false,
        };
        let folder = tempfile::TempDir::new().unwrap();
        let ask = ["ls-remote", "--", address];
        let error = remote.git(folder.path(), &ask).unwrap_err().to_string();
        assert!(error.contains("127.0.0.1:1/web.git"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }
}
