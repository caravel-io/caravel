# Releasing Caravel

Hosts and servers only accept a version of Caravel that is signed with a key that is compiled into the version that they have. A person holds that key, and
it is never on GitHub. So nobody can release anything with only the GitHub account, and a server cannot give its hosts anything else.

## The keys

There are two, made with [minisign](https://jedisct1.github.io/minisign/):

- The first signs releases.
- The second is a spare. It is only used if the first is lost or stolen.

Both have a password. Make them once, on your own computer:

```sh
brew install minisign
minisign -G -p caravel.pub -s caravel.key
minisign -G -p caravel-spare.pub -s caravel-spare.key
```

These are keys of minisign 2, for the signature scheme SLH-DSA. minisign 0.12, which Linux distributions still have, can neither use nor check them. Caravel itself can.

Put the second line of each `.pub` file into `protocol/release-keys.txt`. The first key goes first. Keep both `.key` files and their passwords in the password manager,
and delete the files from the computer. **Whoever has a key file and its password can sign a Caravel that all hosts accept.**

The public halves of both are in `protocol/release-keys.txt` since 2026-12-29. **Without them, no version can be released.** The workflow checks that, as hosts with such a version could never change to
another by themselves.

## A release

This is the only list of what has to be done.

1. Set the version in `[workspace.package]` in `Cargo.toml`. If `devkit/` changed since its last release, raise the version of `caravel-devkit` too, and where it is used.
   Do the same in the repository `caravel-extras` if that changed, and raise `caravel-extras` in `Cargo.toml` here. Raise `rust-version` to the stable Rust that we build with.
2. Run every check, with a build of your own, as the binaries of a release refuse the test key. Until the crates are published, `patch.crates-io` in a `.cargo/config.toml` above the
   repository says where they are. Never commit what that changes in `Cargo.lock`.

   | Check | What it is for |
   |---|---|
   | `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace` | The code |
   | `tests/distro/run.sh` | The resources, the agent and the server on four systems, and with `upgrade.sh` a change of the version with real packages. `all` takes every system |
   | `tests/distro/publish.sh` | From a module on this computer to the agent of a host. After `run.sh`, which makes its images |
   | `tests/vm/selinux.sh` | SELinux, in virtual machines |
   | `tests/extras.sh` in `caravel-extras` | The extras. No workflow runs it |

3. Publish what changed on crates.io, in this order: `fact-rs`, `caravel-devkit`, `caravel-extras`. A version there can never be replaced.
4. Build without any `patch.crates-io`, so that `Cargo.lock` names the published crates. Run `cargo run --example gendocs` and
   `cargo run -p caravel-server --example gendocs_server`. Commit all of it.
5. Push `main`, and start the workflow **Release** by hand. It does everything but publish. The machines of GitHub differ from ours, so do this before there is a tag.
6. Push the tag, such as `v0.5.0`. The workflow builds and tests everything again, and makes a draft of the release.
7. Sign it, which also publishes it:

   ```sh
   scripts/sign-release.sh v0.5.0 ~/caravel.key
   ```

   The script downloads the draft and checks that the list `SHA256SUMS` fits its files, the version and the commit of the tag, and that this workflow built it. It
   shows all of that, and asks. Then it signs the list, publishes the release, and has the website and the container image of the server built.

What is signed is one file, `SHA256SUMS`. It begins with the version and the commit, and has the hash of every other file:

```text
# caravel 0.5.0
# commit 4c1f0e...
1b2c...  caravel-0.5.0-1.aarch64.rpm
```

The image is `ghcr.io/caravel-io/caravel-server`. **After the very first one, make it public**: on GitHub, in the settings of the package, under "Change visibility".
The workflow Image makes it again every week, for the security fixes of Debian. GitHub turns such a schedule off when nothing happened in the repository for 60 days.

## Names that must stay

Servers and hosts of every version find the packages of every other by name, as `package_name` in `protocol/src/signed.rs` makes them. So the names of the packages of
Caravel must not change, nor the form of `SHA256SUMS`, nor what these print: `caravel --version` and `caravel agent ready`, which the version before runs to
try a new one.

## If a key is lost or stolen

1. Make a new pair. In `protocol/release-keys.txt`, remove the old key. The spare becomes the first, and the new one becomes the spare.
2. Release a version with that, signed with the spare. Hosts accept it, as they know the spare.
3. If the key was stolen, tell people to change to that version soon. Until a host has it, it also accepts what the thief signs.

If both are gone, someone has to install the package of a new version on every host by hand.

## By hand

Anyone who has minisign 2 can check a release:

```sh
minisign -Vm SHA256SUMS -x SHA256SUMS.minisig -P "$(grep -v '^#' protocol/release-keys.txt | head -1)"
sha256sum --check --ignore-missing SHA256SUMS
```
