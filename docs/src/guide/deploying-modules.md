# Deploying your modules

A module that one project uses can stay in a folder of that project. Publish it when several projects use it, or when it has code in
[Rust](modules.md#writing-a-module-in-rust), as hosts have no Rust to compile it.

## Ways to publish a module

| You have | Publish with | Hosts need |
|---|---|---|
| A [Caravel server](../server/introduction.md) | [`caravel module publish`](#publish-to-a-caravel-server), which sends the module to the server | To have joined the server |
| No server, and a public repository on GitHub or GitLab | [`caravel module publish`](#releases-on-github-or-gitlab), which pushes the tag. For a module in Rust, CI then makes a release | `git`, and access to both |
| No server, and a web server or a shared folder | [Another place](#keep-binaries-in-another-place) for the binaries | `git`, access to the repository, and access to that place |

If you have a server, publish there. It works for Luau and Rust alike, the repository can stay private, and no CI is needed. A module can also be in
[both places](#publish-to-a-server-and-to-github-or-gitlab).

| | Repository | Server | `Caravel.lock` of the project |
|---|---|---|---|
| Has | The source | The files of each version | The SHA-256 of each file |
| Is used by | Whoever works on the module | Hosts, and `module add` | Hosts, to refuse anything else |

## Git repository of a module

```sh
mkdir caravel-web && cd caravel-web
git init
caravel init --module web
caravel module new-resource Login
```

Add `--rust` to the last command for a resource in Rust. If you wrote the module in a project, copy the files of `modules/web` into the new
folder in place of that command, `.gitignore` included.

`Caravel.toml` has the name of the module:

```toml
[module]
name = "web"
```

Build it, check it, and commit:

```sh
caravel module build
caravel lint
caravel module test
git add .
git commit -m "Add Login"
```

[`caravel module test`](modules.md#test-a-module-in-a-container) runs the tests in Rust, if there are any. Then it applies the examples in a container, and needs Docker or Podman. The workflow that
`caravel init --ci github` writes runs it too. The one for GitLab does not, as it depends on your runners whether they can start privileged containers.

For a module in Rust, `.gitignore` must have these lines, which `new-resource --rust` writes:

```text
/target
/artifacts/*
!/artifacts/description.json
```

A compiled file is a **binary**. Binaries do not belong in git: each version makes the repository larger, and nobody can review them.
Only `artifacts/description.json` belongs there. It is text, and says what the resources are, so that editors and `caravel lint` work without the binary.

## Publish a version

It is the same command for a Caravel server and for GitHub or GitLab. In the folder of the module, once the change is committed and pushed:

```sh
caravel module publish --tag v1.0.0
```

| | Caravel server | GitHub or GitLab |
|---|---|---|
| In the `Caravel.toml` of the module | `[module]` with `name = "web"`, and [`[server]`](#2-publish-a-version) with the `host` | `[module]` with `name = "web"` |
| Once, before the first version | [Save an access token](#1-get-an-access-token) | For a module in Rust: [`caravel init --ci github`](#1-add-the-workflow), or `gitlab` |
| Each version | `caravel module publish --tag v1.0.0` | `caravel module publish --tag v1.0.0` |
| Who compiles code in Rust for the hosts | Your computer | The workflow |
| In a project | `caravel module add web --tag v1.0.0` | `caravel module add https://github.com/you/caravel-web --tag v1.0.0` |

`publish` does this, in this order:

1. It looks at git. If the tag is there already, here or in the remote repository, it must be on the commit that is checked out. That commit must be on a
   branch of the remote repository.
2. It compiles code in Rust, and writes the pages in `docs`. If something that belongs in git was out of date or is not committed, it stops.
3. If there is a server, it sends the module there.
4. It makes the tag in git, unless you made it yourself, and pushes it, if the repository has a remote.

If something is wrong in the first two steps, nothing was published and there is no new tag. If a later one fails, such as the push, run the same command again.
It does what is missing.

- **Only a tag makes a version.** Push to `main` as often as you want: that publishes nothing.
- `publish` pushes the tag and nothing else. It never pushes a branch, and never replaces a tag.
- The tag goes to the remote that `git push` uses for the branch, or else to `origin`. With several others, `git config remote.pushDefault NAME` says which one.
- It uses your keys and settings of git, and needs no token of GitHub or GitLab. Git cannot ask for a password meanwhile, so use an SSH agent or a
  credential helper. If you cannot, push the tag yourself, with `git push origin v1.0.0`.
- It does not run your tests. [`caravel module test`](modules.md#test-a-module-in-a-container) does.
- A module in a folder of a project has no tags of its own. It can go to a server, and `publish` then leaves git alone.

A version is never replaced. To change anything, publish a new one: projects that use a version refuse other files under the same tag.

## Publish to a Caravel server

This example has a private repository, no CI and no release. Everything except the token is done on your own computer.

You need:

- a [Caravel server](../server/introduction.md), version 0.5 or later, whose port 9140 your computer can reach
- `caravel` and `git` on your computer
- for a module in Rust: [Rust](https://rustup.rs), a linker, and the targets for both kinds of Linux hosts

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
```

The linker for the Linux binaries comes with Rust. The other one is for small programs that run while Rust compiles: the package `gcc` on Linux, and
`xcode-select --install` on a Mac.

### 1. Get an access token

On the server:

```sh
sudo caravel-server tokens add laptop --user blackbeard --publish web --facts
```

| Option | Lets you |
|---|---|
| `--user blackbeard` | Say whose token it is. Only an admin can have one that publishes |
| `--publish web` | Publish versions of the module `web`. `--publish 'web,db_*'` names several, and `*` stands for any characters |
| `--facts` | Check a project [for all hosts](../server/validate.md). Leave it out if you do not need that |

Every token can also download all modules of the server, to use them in a project.

On your computer, save the token as the file `~/.config/caravel/token`. Only you may read it:

```sh
chmod 600 ~/.config/caravel/token
```

Do not keep it in the folder of the module.

### 2. Publish a version

Name the server in the `Caravel.toml` of the module, and commit that:

```toml
[module]
name = "web"

[server]
host = "caravel.example.org"
```

If the repository of the module is public, everyone can read that name. To keep it out, use the option `--server caravel.example.org` each time instead.

Then, in the folder of the module:

```sh
git push origin main
caravel module publish --tag v1.0.0
```

```text
published web v1.0.0 on caravel.example.org
  54ef48d5cf51dd048c35390c33e4082233b9181d7a7bfd6f5473047056d7d820  code
  964bd701bb3d832706f26e0c4159fb0d92bf0c52cb5de1df5ee35845fcd314ea  linux-aarch64
  65a9dfb85d00b2beea520ed2c4d25b7fdd46b4c67f20a5da399792accb234a39  linux-x86_64
pushed the tag v1.0.0 to origin
```

A module in Luau has only the line `code`. For one in Rust, the lines of the compiler come before these.

The server gets the files that are committed, and the binaries. Files and folders whose name begins with a dot are left out. If the repository has no
remote, the tag is only made in your clone. A folder without git works too, and has no tag.

A version is never replaced, not even after it was removed from the server. The same files again are no error:

```text
unchanged: web v1.0.0 on caravel.example.org
```

The server does not look at your repository. The tag is there so that you can find the code of a version later.

**A module must not hold secrets.** Every host that has joined and everyone with an access token can download every module of the server. Keep secrets in the
[project](secrets.md), and give them to the module as parameters.

### 3. Use it in a project

The `Caravel.toml` of the project names the server too:

```toml
[server]
host = "caravel.example.org"
```

In the project:

```sh
caravel module add web --tag v1.0.0
```

```text
added web v1.0.0 (54ef48d) to Caravel.toml and Caravel.lock
  54ef48d5cf51dd048c35390c33e4082233b9181d7a7bfd6f5473047056d7d820  code
  964bd701bb3d832706f26e0c4159fb0d92bf0c52cb5de1df5ee35845fcd314ea  linux-aarch64
  65a9dfb85d00b2beea520ed2c4d25b7fdd46b4c67f20a5da399792accb234a39  linux-x86_64
use it as caravel.web.Login
```

The hashes are those that `publish` printed. `Caravel.toml` now has:

```toml
[dependencies]
web = { server = "caravel.example.org", tag = "v1.0.0" }
```

`Caravel.lock` has the hashes. Commit both files, and declare the resource in a manifest.

### 4. Apply it on the hosts

There is nothing to set up. A host that has [joined the server](../server/hosts.md) downloads the module in its next run:

```text
applying init.cvl on web1 (Rocky Linux 8.10, caravel 0.9.0)
changed: web.Login /etc/issue (created)
1 resource: 1 changed in 10 ms
```

- It shows the certificate that it has from joining. It needs no `git`, no token and no access to the repository.
- It downloads the code and the binary for its own system, and refuses both if they do not match `Caravel.lock`.
- It keeps them in its [cache](../reference/config-toml.md), and compares the binary again before each run.
- If the server is down, it goes on with what it has. A run that needs a new version fails.
- The project must name the server as `[server]` in the settings of the host does, with the same name and port.

On the server, `modules show` says who published a version, and when it was last downloaded:

```sh
sudo caravel-server modules show web
```

```text
web v1.0.0, published 2026-12-28 23:17 UTC by blackbeard-laptop
  last downloaded 5 min ago
  54ef48d5cf51dd048c35390c33e4082233b9181d7a7bfd6f5473047056d7d820  code, 7.2 kB
  964bd701bb3d832706f26e0c4159fb0d92bf0c52cb5de1df5ee35845fcd314ea  linux-aarch64, 1.8 MB
  65a9dfb85d00b2beea520ed2c4d25b7fdd46b4c67f20a5da399792accb234a39  linux-x86_64, 2.1 MB
```

### The next version

In the module, commit the change, then:

```sh
git push origin main
caravel module publish --tag v1.1.0
```

In the project, change the tag in `Caravel.toml`, then:

```sh
caravel module update web
```

Commit `Caravel.toml` and `Caravel.lock`. Hosts change when they get this commit, and not before.

### Publish from CI

Make a token for the job, with no more than it needs:

```sh
sudo caravel-server tokens add ci-web --user blackbeard --publish web
```

Keep it as a secret of the CI, and pass it on standard input. A job for GitLab, for each tag:

```yaml
publish:
  rules:
    - if: $CI_COMMIT_TAG =~ /^v/
  script:
    - printf '%s' "$CARAVEL_TOKEN" | caravel module publish
      --tag "$CI_COMMIT_TAG" --token-file -
```

- The runner must reach port 9140 of the server.
- Its image needs `caravel` and `git`, and for a module in Rust also Rust and the two targets.
- Make `CARAVEL_TOKEN` a masked and protected variable, and protect the tags `v*`.
- `caravel init --ci` does not write this job.

### Modules on the server

| Command | What it does |
|---|---|
| `caravel-server modules` | Lists the modules |
| `caravel-server modules show web` | Shows the versions of a module |
| `caravel-server modules add /opt/caravel-web --tag v1.0.0` | Adds a version from a folder on the server |
| `caravel-server modules remove web v1.0.0` | Removes a version |
| `caravel-server modules verify` | Compares every file with its SHA-256 |

They need `sudo`. The web GUI lists the modules too, on its page Modules.

`modules add` runs as the user `caravel-server`, which must be able to read the folder. The home of root does not work. A clone must
belong to root or to `caravel-server`. The server compiles nothing: a module in Rust must have its files in `artifacts/release`, from
`caravel module build --release`.

`modules remove` asks first. Hosts that have the version keep using it. Hosts that need it and do not have it fail, such as new ones, so it is best to move your projects to another version before. The [audit log](../server/access.md#the-audit-log) has every version that was published or removed.

[Keeping modules on the server](../server/modules.md) says where the files are, how much space they may take, and how to
keep them on a mount such as NFS.

### Modules of others

The server can follow a public repository and get its releases. Hosts then need no access to the internet.

```sh
sudo caravel-server modules follow web https://github.com/you/caravel-web
sudo caravel-server modules sync
```

```text
following web at https://github.com/you/caravel-web
new: web v1.2.0 (linux-aarch64 and linux-x86_64, 4.2 MB)
```

| Command | What it gets |
|---|---|
| The first `modules sync` | The newest release |
| Every later one | All releases that are newer than those here, at most 10 at a time |
| `modules sync web --tag v1.1.0` | This version |

- The name is the one in `[module]` of the module's `Caravel.toml`.
- A release is a tag such as `v1.2.0` or `1.2.0`. Others, such as `v2.0.0-rc1`, need `--tag`.
- Only public repositories with an `https://` address work.
- Binaries come from the [release](#releases-on-github-or-gitlab) of the tag, and must have the hashes that are listed there.
- If a tag moves later, `sync` warns, and the server keeps what it has.
- If one module fails, the others are still looked at, and the command fails at the end.
- The server needs `git`, and `prlimit` from the package `util-linux`.
- `caravel-server modules unfollow web` ends it. The versions stay.

No host changes by this. That takes a new tag in `Caravel.toml` of a project, and `caravel module update`. Read what is new in the module
first.

The service never connects to anything by itself. To look for releases every night, declare this on the server:

```lua
caravel.core.Timer{
  name     = "caravel-modules-sync",
  command  = "/usr/bin/caravel-server modules sync",
  schedule = "*-*-* 03:00",
  user     = "caravel-server",
}
```

## Releases on GitHub or GitLab

This example has a public repository on GitHub and no Caravel server. GitLab works the same way.

A module in Luau needs only the tag, so for that, skip to [step 2](#2-publish-the-tag). The binaries of a module in Rust are files of a **release**, which
belongs to a tag. All files of a release are its **artifacts**. A workflow compiles and publishes them.

Hosts download these files without signing in, so **the release must be public**. For a private repository, use
[a Caravel server](#publish-to-a-caravel-server) or [another place](#keep-binaries-in-another-place).

### 1. Add the workflow

Run this in the module, once it has a resource in Rust:

```sh
caravel init --ci github
git add .
git commit -m "Add the workflows"
```

This writes two files:

| File | What it does |
|---|---|
| `.github/workflows/caravel.yml` | Runs `caravel lint` and `caravel module test` on every push |
| `.github/workflows/caravel-release.yml` | Publishes a release for every tag that starts with `v` |

With `--ci gitlab`, both are jobs in `.gitlab-ci.yml`, without `caravel module test`. The release job keeps the files in the package registry of
the project, so that must be turned on, and links to them in the release.

### 2. Publish the tag

```sh
git push origin main
caravel module publish --tag v1.0.0
```

```text
unchanged: artifacts/linux-x86_64
unchanged: docs/Login.md
pushed the tag v1.0.0 to origin
  its workflow builds the binaries and publishes them: https://github.com/you/caravel-web/actions/workflows/caravel-release.yml
```

For a module in Rust, open the link to see how far the workflow is. It takes some minutes. Before it is done, nobody can add this version to a project. For a
module in Luau, the link leads to the tag, and the version is there at once.

The workflow compiles the module for Linux on x86_64 and on ARM with `caravel module build --release`, and publishes these files:

```text
web-linux-aarch64
web-linux-x86_64
web-SHA256SUMS
```

It fails, and publishes nothing, if `description.json`, `Cargo.lock` or a page in `docs` is not what the code gives. So what
is in git always belongs to the binaries of the release. `publish` looks at this too, before it pushes the tag. It also refuses a module in Rust whose
commit has no such workflow, as the tag would have no binaries.

If the workflow fails for another reason, such as a network that was down, run it again on its page. If the code has to change, publish that under a new tag.

### 3. Use it in a project

[Use a published module in a project](#use-a-published-module-in-a-project) below has this in full:

```sh
caravel module add https://github.com/you/caravel-web --tag v1.0.0
```

### The next version

In the module, commit the change, then:

```sh
git push origin main
caravel module publish --tag v1.1.0
```

In the project, change the tag in `Caravel.toml`, then run `caravel module update web`.

## Publish to a server and to GitHub or GitLab

A module can be on your server for your own hosts, and on GitHub for everyone else. No setting is needed for that: name the server in `[server]`, or use
`--server`, and have the workflow in the repository.

```sh
caravel module publish --tag v1.0.0
```

```text
published web v1.0.0 on caravel.example.org
  54ef48d5cf51dd048c35390c33e4082233b9181d7a7bfd6f5473047056d7d820  code
  964bd701bb3d832706f26e0c4159fb0d92bf0c52cb5de1df5ee35845fcd314ea  linux-aarch64
  65a9dfb85d00b2beea520ed2c4d25b7fdd46b4c67f20a5da399792accb234a39  linux-x86_64
pushed the tag v1.0.0 to origin
  its workflow builds the binaries and publishes them: https://github.com/you/caravel-web/actions/workflows/caravel-release.yml
```

The binaries on the server are from your computer, and those of the release from the workflow. They can have different hashes. That is no problem, as a project
gets a module from one of the two, and its `Caravel.lock` has the hashes from there.

## Use a published module in a project

In the project:

```sh
caravel module add https://github.com/you/caravel-web --tag v1.0.0
```

```text
added web v1.0.0 (3f1c2ab) to Caravel.toml and Caravel.lock
it has binaries for linux-aarch64 and linux-x86_64
use it as caravel.web.Login
```

This downloads the binaries once, and writes the SHA-256 of each to `Caravel.lock`, beside the commit. Both of these files belong in git.
None of the binaries is run.

When a host first applies a manifest that uses the module, it downloads the binary for its own system and compares
its SHA-256 with the one in `Caravel.lock`. If they differ, it deletes the file and the run stops. Otherwise it keeps
the binary in its [cache](../reference/config-toml.md), and compares it again before each run. So whoever can change the
release of a module cannot change what your hosts run. That takes a commit in your project.

To move to another version, change the tag in `Caravel.toml` and run `caravel module update web`.

- **A module in Rust needs a tag.** With `--branch` or `--rev` it is an error, as only a tag has a release.
- If the binaries of a version were replaced since you added it, `caravel module update` stops and says so.
- A host needs the web server only once for each version. After that, it runs without it.

## Keep binaries in another place

The addresses of releases follow from the address of the repository if it is on `github.com`, or on a host with
`gitlab` in its name. For anything else, `Caravel.toml` of the module says where the binaries are. That can be any web
server that your hosts reach:

```toml
[module]
name = "web"
artifacts = "https://modules.example.org/web/{tag}/{file}"
```

Caravel replaces `{tag}` with the tag, and `{file}` with the name of a file, such as `web-linux-x86_64`. Both must be
there. The address must be `https://`, or an absolute path, such as
`/shared/caravel/web/{tag}/{file}` for a file system that all hosts mount.

To publish a version, on a computer with Rust:

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
git push origin main
caravel module build --release
scp -r artifacts/release modules.example.org:/var/www/modules/web/v1.0.0
caravel module publish --tag v1.0.0
```

`caravel module build --release` writes the three files to `artifacts/release`. If something that belongs in git was out
of date, it updates that and stops. Commit it, and run the command again. Copy the files
before you publish the tag, so that nobody finds a version without binaries.

Do not write a password in this address: it is in the repository, for everyone who can read it.

For other systems, use `--for`. Only a Mac can compile for `macos-aarch64`.

## Errors when publishing a module

| Message | What to do |
|---|---|
| `getting web-SHA256SUMS of the release v1.0.0: downloading … failed` | There is no release for that tag, or it is not public. Look at the workflow of the module, which may still be running |
| `it has code in Rust, so it needs a tag` | Use `--tag` in place of `--branch` or `--rev` |
| `the binary for linux-x86_64 was replaced after its hash was written down` | Somebody changed the files of a release. Find out who and why before you go on |
| `the module web has no binary for …` | The release has none for that system. Its maintainer can add one with `--for`, in a new version |
| `the module web was not compiled for … here` | The module is in a folder. Run `caravel module build web`, or give it a repository |
| `not committed: …` | Commit what belongs to the module, and list anything else in `.gitignore` |
| `the tag v1.0.0 is on another commit than the one that is checked out` | Check out the tag, or publish under a new one. If you made the tag by mistake and nothing has it yet, delete it with `git tag -d v1.0.0` |
| `the commit that is checked out is not on a branch of origin yet` | Push the branch. If somebody else has pushed that commit, run `git fetch` |
| `there is nowhere to publish web` | Name a server, or add a remote to the repository with `git remote add origin ADDRESS` |
| `no workflow in this commit builds its binaries for a release` | Run `caravel init --ci github` or `--ci gitlab`, and commit what it writes |
| `web v1.0.0 is on caravel.example.org, but origin did not get the tag` | The message says why git could not push. Run the same command again |
| `… is a key for a caravel-server, and must not be in a module` | Move the token out of the folder. If it was committed, remove it on the server and make a new one |
| `this access token may not publish the module web` | Make a token with `--publish web`. The rights of a token cannot be changed |
| `the server has web v1.0.0 already, with other files` | Publish under a new tag |
| `web v1.0.0 was removed from the server on …` | Move the project to another version, or publish the very same files again |
| `this host has not joined caravel.example.org, and there is no access token` | On a host, let it [join the server](../server/hosts.md). Elsewhere, save an [access token](#1-get-an-access-token) |
| `the server cannot use its folder with the modules now` | `journalctl -u caravel-server` on the server says why. If the folder is a mount, it may not be there |
| `may not be run here` | The cache is on a file system mounted with `noexec`. Set `cache_dir` in the [settings](../reference/config-toml.md) |
