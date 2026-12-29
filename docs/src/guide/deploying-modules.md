# Deploying your modules

A module that you use in one project can stay in a folder of that project. To use it in several projects, or to give it
to others, put it in a git repository of its own and give each version a tag. This page says how, and how the hosts
get the binaries of [modules in Rust](modules.md#writing-a-module-in-rust).

You do not have to publish anything. A module in Luau can stay in your project for good. A private repository works
too, and so does a web server or a shared folder of your own for the binaries.

| Your module | What hosts need |
|---|---|
| Luau, in the project's folder | Nothing more. It comes with the project |
| Luau, in its own repository | `git`, and access to the repository |
| Rust, in the project's folder | Nothing, on the computer where you built it. Hosts that get the project from git do not have its binary |
| Rust, in its own repository | `git`, access to the repository, and access to the files of its releases |

## Why Rust modules need releases

Hosts have no Rust, so they need a binary of the module, compiled already. A binary does not belong in git: it
makes the repository larger with every version, and nobody can review it. So the repository has the source,
and `artifacts/description.json`, which is text and says what the resources are. The binaries are files of a
**release**, which belongs to a tag.

With the description, everything apart from applying works without the binary: editors, `caravel validate` and the
module's pages.

`caravel validate` warns about a module in Rust in the project's own folder. It works on the computer where you
built it, which is fine while you write it.

## A repository of its own

Make an empty folder into a module, and into a git repository:

```sh
mkdir caravel-web && cd caravel-web
git init
caravel init --module web
```

This writes `Caravel.toml`, where `[module]` has the name:

```toml
[module]
name = "web"
```

If you wrote the module in a project, copy the files of `modules/web` into the new folder, `.gitignore` included.
Otherwise, write a resource with `caravel module new-resource Login`, and add `--rust` for one in Rust.

Then build it, check it, and commit:

```sh
caravel module build
caravel validate
git add .
git commit -m "Add Login"
```

For a module in Rust, `.gitignore` must have these lines, which `new-resource --rust` writes:

```text
/target
/artifacts/*
!/artifacts/description.json
```

A module in Luau is finished now: push it with a tag, as [below](#a-new-version), and use it.

## Releases on GitHub or GitLab

`caravel init --ci` writes a workflow that publishes the binaries. Run it in the module, once it has a resource in
Rust:

```sh
caravel init --ci github
```

This writes two files, which you commit:

| File | What it does |
|---|---|
| `.github/workflows/caravel.yml` | Runs `caravel validate` on every push |
| `.github/workflows/caravel-release.yml` | Publishes a release for every tag that starts with `v` |

With `--ci gitlab`, both are jobs in `.gitlab-ci.yml`. The release job keeps the files in the package registry of
the project, so that must be turned on, and links to them in the release.

For each tag, the workflow compiles the module for Linux on x86_64 and on ARM with
`caravel module build --release`, and publishes these files:

```text
web-linux-aarch64
web-linux-x86_64
web-SHA256SUMS
```

It fails, and publishes nothing, if `description.json`, `Cargo.lock` or a page in `docs` is not what the code gives. So what
is in git always belongs to the binaries of the release.

Hosts download these files without signing in, so **the release must be public**. For a private repository, use
[another place](#binaries-in-another-place).

### A new version

```sh
git push origin main
git tag v1.0.0
git push origin v1.0.0
```

A version stays what it is. To change anything, publish a new one: projects that use a version refuse other
binaries under the same tag.

## Using it in a project

In the project:

```sh
caravel module add https://github.com/you/caravel-web --tag v1.0.0
```

```text
added web v1.0.0 (3f1c2ab) to Caravel.toml and Caravel.lock
it has binaries for linux-aarch64 and linux-x86_64
use it as caravel.web.Login
```

This downloads the binaries once, and writes the SHA-256 of each to `Caravel.lock`, beside the commit. Commit both files.
None of the binaries is run.

When a host first applies a manifest that uses the module, it downloads the binary for its own system and compares
its SHA-256 with the one in `Caravel.lock`. If they differ, it deletes the file and the run stops. Otherwise it keeps
the binary in its [cache](../reference/config-toml.md), and compares it again before each run. So whoever can change the
release of a module cannot change what your hosts run. That takes a commit in your project.

To move to another version, change the tag in `Caravel.toml` and run `caravel module update web`.

- **A module in Rust needs a tag.** With `--branch` or `--rev` it is an error, as only a tag has a release.
- If the binaries of a version were replaced since you added it, `caravel module update` stops and says so.
- A host needs the web server only once for each version. After that, it runs without it.

## Binaries in another place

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

To publish a version by hand, on a computer with Rust:

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
git tag v1.0.0
caravel module build --release
scp -r artifacts/release modules.example.org:/var/www/modules/web/v1.0.0
git push origin main v1.0.0
```

`caravel module build --release` writes the three files to `artifacts/release`. If something that belongs in git was out
of date, it updates that and stops. Commit it, move the tag to that commit, and run the command again. Copy the files
before you push the tag, so that nobody finds a version without binaries.

Do not write a password in this address: it is in the repository, for everyone who can read it.

For other systems, use `--for`. Only a Mac can compile for `macos-aarch64`.

## A Caravel server as the host

`caravel-server` cannot hold modules yet. This is planned, so that hosts get binaries with the certificate that they
already have, and private modules need nothing else. Until then, use a release or a place of your own.

## When something fails

| Message | What to do |
|---|---|
| `getting web-SHA256SUMS of the release v1.0.0: downloading … failed` | There is no release for that tag, or it is not public. Look at the workflow of the module, which may still be running |
| `it has code in Rust, so it needs a tag` | Use `--tag` in place of `--branch` or `--rev` |
| `the binary for linux-x86_64 was replaced after its hash was written down` | Somebody changed the files of a release. Find out who and why before you go on |
| `the module web has no binary for …` | The release has none for that system. Its maintainer can add one with `--for`, in a new version |
| `the module web was not compiled for … here` | The module is in a folder. Run `caravel module build web`, or give it a repository |
| `may not be run here` | The cache is on a file system mounted with `noexec`. Set `cache_dir` in the [settings](../reference/config-toml.md) |
