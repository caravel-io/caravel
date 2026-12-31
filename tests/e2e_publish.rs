//! `caravel module publish` without a server: what goes to the git repository. `server/tests/e2e/hosting.rs` has the rest.

mod common;

use std::fs;
use std::path::Path;

use common::{Project, Run, git};

const LOGIN: &str = r#"--- What people see before they log in.
---
--- ```lua
--- caravel.web.Login{ path = "/tmp/issue" }
--- ```
export type Params = {
  --- Where it goes.
  path: string,
}

return function(params: Params)
  caravel.core.File{ path = params.path, content = "ahoy\n" }
end
"#;

const GITHUB: &str = "git@github.com:you/caravel-web.git";

fn module() -> Project {
    let p = Project::new(&[
        ("Caravel.toml", "[module]\nname = \"web\"\n"),
        ("Login.cvl", LOGIN),
    ]);
    p.run(&["module", "build"]).ok();
    p
}

fn publish(p: &Project, tag: &str) -> Run {
    p.finished(p.publish(&["--tag", tag]).output().unwrap())
}

fn commit(p: &Project, message: &str) {
    let repo = p.root("repo");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", message]);
}

/// Everything that a repository has.
fn refs(repository: &Path) -> String {
    git(
        repository,
        &["for-each-ref", "--format=%(refname) %(objecttype)"],
    )
}

#[test]
fn a_tag_is_made_and_pushed_and_nothing_else() {
    let p = module();
    let (repo, remote) = (p.root("repo"), p.with_remote(GITHUB));
    // What git would push too, or ask for, if nothing were said about it.
    git(&repo, &["tag", "-a", "-m", "mine", "private"]);
    git(&repo, &["branch", "secret"]);
    for (name, value) in [
        ("push.followTags", "true"),
        ("push.default", "matching"),
        ("tag.gpgSign", "true"),
    ] {
        git(&repo, &["config", name, value]);
    }
    let run = publish(&p, "v1.0.0");
    run.ok()
        .says("pushed the tag v1.0.0 to origin\n  https://github.com/you/caravel-web/releases/tag/v1.0.0\n");
    let wanted = "refs/heads/main commit\nrefs/tags/v1.0.0 commit\n";
    assert_eq!(refs(&remote), wanted);
    let here = git(&repo, &["rev-parse", "HEAD", "v1.0.0"]);
    assert_eq!(here, git(&remote, &["rev-parse", "main", "v1.0.0"]));

    // Again is no error, also in a clone without the tag.
    publish(&p, "v1.0.0")
        .ok()
        .says("unchanged: the tag v1.0.0 on origin\n");
    git(&repo, &["tag", "-d", "v1.0.0"]);
    publish(&p, "v1.0.0").ok().says("unchanged: the tag");
    assert!(git(&repo, &["tag"]).contains("v1.0.0"));

    // Another commit is refused, whether the tag is here or only there.
    commit(&p, "two");
    p.push();
    publish(&p, "v1.0.0")
        .fails_with("the tag v1.0.0 is on another commit than the one that is checked out");
    git(&repo, &["tag", "-d", "v1.0.0"]);
    publish(&p, "v1.0.0").fails_with("the tag v1.0.0 is on another commit on origin than");
    assert_eq!(refs(&remote), wanted);

    // One with a message, which its author made.
    git(
        &repo,
        &[
            "-c",
            "tag.gpgSign=false",
            "tag",
            "-a",
            "-m",
            "new",
            "v1.1.0",
        ],
    );
    publish(&p, "v1.1.0").ok().says("pushed the tag v1.1.0");
    assert!(refs(&remote).contains("refs/tags/v1.1.0 tag\n"));
    publish(&p, "v1.1.0").ok().says("unchanged: the tag v1.1.0");
}

#[test]
fn what_is_not_ready_is_not_published() {
    let p = module();
    publish(&p, "v1.0.0").fails_with(
        "there is nowhere to publish web: name a caravel-server with --server, or with [server] in Caravel.toml",
    );
    let (repo, remote) = (p.root("repo"), p.with_remote(GITHUB));
    let wanted = refs(&remote);
    p.run(&["module", "publish", "--tag", "--force"])
        .fails_with("--tag");
    for tag in ["-f", "v1:refs/heads/main", "+v1", "v1 v2", "refs/heads/x"] {
        let tag = format!("--tag={tag}");
        let run = p.finished(p.publish(&[&tag]).output().unwrap());
        run.fails_with("the tag of a module is made of");
    }
    let run = p
        .publish(&["--tag", "v1.0.0", "--for", "macos-aarch64"])
        .output();
    p.finished(run.unwrap())
        .fails_with("--for is about the binaries on a caravel-server");

    p.write("notes.txt", "x");
    publish(&p, "v1.0.0").fails_with("not committed: notes.txt");
    commit(&p, "two");
    publish(&p, "v1.0.0").fails_with(
        "the commit that is checked out is not on a branch of origin yet; push it with `git push origin main`",
    );
    p.push();
    let login = p.read("Login.cvl").replace("Where it goes", "Its place");
    p.write("Login.cvl", &login);
    commit(&p, "three");
    p.push();
    publish(&p, "v1.0.0").fails_with("out of date until now: docs/Login.md");

    // Nothing of this left a tag, here or there.
    assert_eq!(refs(&remote), wanted);
    assert_eq!(git(&repo, &["tag"]), "");
}

#[test]
fn a_failed_push_can_be_repeated() {
    let p = module();
    let (repo, remote) = (p.root("repo"), p.with_remote(GITHUB));
    let hook = remote.join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho 'closed today' >&2\nexit 1\n").unwrap();
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&hook, mode).unwrap();
    publish(&p, "v1.0.0")
        .fails_with("origin did not get the tag v1.0.0")
        .says("closed today");
    // So that a correction can get this tag.
    assert_eq!(git(&repo, &["tag"]), "");
    fs::remove_file(&hook).unwrap();
    commit(&p, "two");
    p.push();
    publish(&p, "v1.0.0").ok().says("pushed the tag v1.0.0");
}

#[test]
fn the_remote_is_the_one_that_git_pushes_to() {
    let p = module();
    let origin = p.with_remote(GITHUB);
    let repo = p.root("repo");
    let other = p.root("remotes/other.git");
    git(
        &p.root("remotes"),
        &["clone", "-q", "--bare", "you/caravel-web.git", "other.git"],
    );
    // A name that is an option to a careless program.
    let address = "git@gitlab.example.org:other.git";
    git(&repo, &["config", "remote.--force.url", address]);
    git(
        &repo,
        &[
            "config",
            "remote.--force.fetch",
            "+refs/heads/*:refs/remotes/--force/*",
        ],
    );
    publish(&p, "v1.0.0").ok().says("to origin");
    git(&repo, &["update-ref", "refs/remotes/--force/main", "HEAD"]);
    git(&repo, &["config", "branch.main.pushRemote", "--force"]);
    publish(&p, "v1.1.0").ok().says(
        "pushed the tag v1.1.0 to --force\n  https://gitlab.example.org/other/-/tags/v1.1.0\n",
    );
    assert!(!refs(&origin).contains("v1.1.0") && refs(&other).contains("v1.1.0"));

    git(&repo, &["config", "--unset", "branch.main.pushRemote"]);
    git(&repo, &["config", "branch.main.remote", "origin"]);
    git(&repo, &["remote", "rename", "origin", "first"]);
    publish(&p, "v1.2.0").ok().says("to first");
    // Without anything that names one, there is no guess.
    git(&repo, &["config", "--unset", "branch.main.remote"]);
    publish(&p, "v1.3.0").fails_with("the repository has several remotes");
}

#[test]
fn a_module_in_a_project_gets_no_tag() {
    let p = module();
    fs::create_dir_all(p.root("repo/modules/web")).unwrap();
    for name in ["Caravel.toml", "Login.cvl", "docs"] {
        fs::rename(
            p.root("repo").join(name),
            p.root("repo/modules/web").join(name),
        )
        .unwrap();
    }
    p.write(
        "Caravel.toml",
        "[dependencies]\nweb = { path = \"modules/web\" }\n",
    );
    let remote = p.with_remote(GITHUB);
    let run = p.finished(p.publish(&["web", "--tag", "v1.0.0"]).output().unwrap());
    run.fails_with("give the module a git repository of its own, with a remote");
    assert_eq!(refs(&remote), "refs/heads/main commit\n");
}

#[test]
fn a_module_in_rust_needs_a_workflow() {
    let p = module();
    p.write(
        "Cargo.toml",
        "[package]\nname = \"web\"\nversion = \"0.0.0\"\n",
    );
    p.with_remote(GITHUB);
    publish(&p, "v1.0.0").fails_with(
        "no workflow in this commit builds its binaries for a release; `caravel init --ci github` writes one",
    );
    // It must be in the commit, as GitHub looks there.
    p.run(&["init", "--ci", "github"]).ok();
    publish(&p, "v1.0.0").fails_with("no workflow in this commit");
    commit(&p, "two");
    p.push();
    publish(&p, "1.0.0").fails_with("only runs for tags that begin with v, such as v1.0.0");

    let repo = p.root("repo");
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "git@git.example.org:you/caravel-web.git",
        ],
    );
    publish(&p, "v1.0.0").fails_with("hosts would not find its binaries");
    git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "git@gitlab.example.org:you/caravel-web.git",
        ],
    );
    publish(&p, "v1.0.0").fails_with("`caravel init --ci gitlab` writes one");
}
