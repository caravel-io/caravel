# Installation

See [Supported systems](supported-systems.md) for compatibility information.

On Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh | sudo sh
```

There is no release for Macs yet. You can build Caravel there [from source](#from-source), or use it in a [container](#in-a-container-for-practice).

Check that it worked:

```sh
caravel --version
```

Caravel is a single compiled binary with no runtime dependencies. You do not have to install a language or any libraries first. You install the same program on
every machine that you want to manage, and on your own computer, where you write and check your code.

On Windows, you can use it in the [Windows Subsystem for Linux](https://learn.microsoft.com/windows/wsl/install) (WSL), where you install it with the command for Linux. There is no version
for Windows itself.

## What the script does

It downloads the latest [release](https://github.com/caravel-io/caravel/releases) for your processor, compares its checksum, and puts `caravel` in `/usr/local/bin`. The manual pages and the completions for your shell go in
`/usr/local/share`. Without `sudo`, it uses `~/.local/bin` and `~/.local/share`, where only you can run it. Set `CARAVEL_VERSION` to get another version than the latest, and `CARAVEL_INSTALL_DIR` for another folder.

In a new shell, Tab completes the commands. For this, bash needs the package `bash-completion`.

There is a manual page for each command and each resource. To read them, the machine needs the program `man`, which many containers do not have:

```sh
man caravel-apply
man caravel-File
```

To upgrade, run the script again. Early versions change a lot, so read the [release notes](https://github.com/caravel-io/caravel/releases) before you do. An [agent](agent.md) that is running goes on with the new version after its next
run.

A host needs `git` too if its [agent](agent.md#get-the-code-from-git) or its
[modules](using-modules.md#access-of-hosts-to-modules) get code from a git repository. The optional server is
[another program](../server/installation.md#install-the-server), with a package of its own.

What you install on your hosts is free software under the [Apache-2.0](https://github.com/caravel-io/caravel/blob/main/LICENSE) license, and the server is under the [AGPL-3.0](https://github.com/caravel-io/caravel/blob/main/server/LICENSE).

> **`sudo: caravel: command not found`?** On Red Hat family systems `sudo` does not look in
> `/usr/local/bin`. Use `sudo /usr/local/bin/caravel`, or open a root shell with `sudo -i`. The
> [packages](#with-a-package) put it in `/usr/bin`, where `sudo` finds it.

## From your own Caravel server

If you have a [Caravel server](../server/introduction.md), one command [installs Caravel from it](../server/versions.md#install-caravel-on-a-host) and has
the host join. The host needs no access to the internet.

## From a release

To do by hand what the script does, get the `.tar.gz` for your system from the
[releases](https://github.com/caravel-io/caravel/releases). It holds the program, and in the folder `share` the manual pages, completions for shells and highlighting for Vim. On Linux with
x86_64:

```sh
curl -fsSLO \
  https://github.com/caravel-io/caravel/releases/latest/download/caravel-linux-x86_64.tar.gz
curl -fsSLO \
  https://github.com/caravel-io/caravel/releases/latest/download/caravel-linux-x86_64.tar.gz.sha256
sha256sum -c caravel-linux-x86_64.tar.gz.sha256
tar -xzf caravel-linux-x86_64.tar.gz caravel
sudo install -m 0755 caravel /usr/local/bin/caravel
```

For ARM, the file is `caravel-linux-aarch64.tar.gz`.

The checksum only shows that the download is complete, as it comes from the same place as the file. Each release is also signed, and [Releasing](https://github.com/caravel-io/caravel/blob/main/docs/dev/RELEASING.md#by-hand) has
the commands to check the signature. That needs minisign 2.

## With a package

Each [release](https://github.com/caravel-io/caravel/releases) also has `.deb` and `.rpm` packages.
Download the one for your system, then:

```sh
sudo apt install ./caravel_0.9.0-1_amd64.deb
sudo dnf install ./caravel-0.9.0-1.x86_64.rpm
```

There is no apt or dnf repository for Caravel, so `apt upgrade` and `dnf upgrade` do not bring a new
version, unless you put the packages in a repository of your own. To upgrade, install the package of the
new version in the same way.

## From source

To try changes that are not released yet, build Caravel yourself. You need Git, a C and C++
compiler, and [Rust](https://rustup.rs).

First the compiler and Git, on Debian or Ubuntu:

```sh
sudo apt update
sudo apt install build-essential curl git
```

On Rocky, Alma, RHEL or Fedora:

```sh
sudo dnf install gcc gcc-c++ make curl git
```

On a Mac, run `xcode-select --install`.

Then Rust. Use rustup, as the version your distribution packages is often too old. When it
has finished, open a new terminal so that `cargo` is found:

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Now build Caravel, which takes a few minutes, and copy it to where every user can run it:

```sh
git clone https://github.com/caravel-io/caravel
cargo install --path caravel
sudo install -m 0755 ~/.cargo/bin/caravel /usr/local/bin/caravel
```

For the manual pages and the completions, also run this in the folder `caravel`:

```sh
cargo run --release --example genshare -- share
sudo cp -R share/. /usr/local/share/
```

To upgrade, run `git pull` in the `caravel` directory and repeat the `cargo install` and
`sudo install` commands.

## In a container for practice

With [Docker](https://docs.docker.com/get-started/get-docker/), you can have a machine to practice
on, on Linux, Mac or Windows. Create a file named `Dockerfile` in an empty folder:

```dockerfile
FROM debian:13
RUN apt-get update && apt-get install -y systemd systemd-sysv ca-certificates curl git nano
RUN curl -fsSL https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh | sh
CMD ["/sbin/init"]
```

In that folder, build it, start it, and open a root shell in it:

```sh
docker build -t caravel-try .
docker run -d --name web1 --hostname web1 --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker exec -it web1 bash -c 'umask 022; cd; exec bash'
```

In the last command, `umask 022` makes sure that only you can change the files that you create. Without it, the agent refuses a manifest, as every user could change it.

The container runs systemd, so services work as on a real machine. The options are for systemd:

- `--cap-add SYS_ADMIN` lets it mount file systems.
- `--security-opt writable-cgroups=true` lets it keep track of the processes of each service. It needs Docker 28 or newer.
- `--security-opt apparmor=unconfined` is for Ubuntu and Debian, where Docker does not let a container mount anything otherwise.
- `--tmpfs` gives it empty folders in memory, as after a restart.

They give the container more power over your computer than other containers have: use it to practice, not to run things you do
not trust. The settings of the kernel are those of your computer, so `Sysctl` cannot change them there.

Leave the shell with `exit`, and delete the machine with `docker rm -f web1`.

## Uninstall Caravel

If the [agent](agent.md) runs on the machine, stop it first:

```sh
sudo systemctl disable --now caravel-agent
sudo rm /etc/systemd/system/caravel-agent.service
sudo systemctl daemon-reload
```

Then remove the package, or delete `/usr/local/bin/caravel`. What Caravel set up on the machine stays as it
is. These folders stay too, until you delete them:

| Folder | What is in it |
|---|---|
| `/etc/caravel` | The [settings](../reference/config-toml.md), custom facts, and the key that opens this host's [secrets](secrets.md) |
| `/var/lib/caravel` | The last report, the code of the agent, and the [old versions of files](history.md) |
| `/var/cache/caravel` | Modules downloaded from git |

Users who ran Caravel without `sudo` have the last two in `~/.local/state/caravel` and `~/.cache/caravel`,
and your own key for secrets is in `~/.config/caravel`.

Next: [your first manifest](first-manifest.md).
