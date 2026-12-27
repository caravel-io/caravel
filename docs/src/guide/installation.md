# Installation

Caravel is one program, `caravel`. Install it on every machine you want it to manage.

Releases are for Linux (glibc 2.28 or newer) on x86_64 and ARM, and for Macs with Apple silicon.
Early versions change a lot, so read the
[release notes](https://github.com/caravel-io/caravel/releases) before you upgrade.

## With the install script

As root, so that it goes in `/usr/local/bin`, where every user can run it from:

```sh
curl -fsSL \
  https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh \
  | sudo sh
```

Without `sudo`, it goes in `~/.local/bin` if you cannot write to `/usr/local/bin`.
`CARAVEL_VERSION` picks a version, and `CARAVEL_INSTALL_DIR` another place.

Check that it worked:

```sh
caravel --version
```

To upgrade, run it again.

> **`sudo: caravel: command not found`?** On Red Hat family systems `sudo` does not look in
> `/usr/local/bin`. Use `sudo /usr/local/bin/caravel`, or open a root shell with `sudo -i`.

## With a package

Each [release](https://github.com/caravel-io/caravel/releases) also has `.deb` and `.rpm` packages.
Download the one for your system, then:

```sh
sudo apt install ./caravel_0.3.1-1_amd64.deb
sudo dnf install ./caravel-0.3.1-1.x86_64.rpm
```

## In a container, to practise

With [Docker](https://docs.docker.com/get-started/get-docker/), you can have a machine to practise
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
docker run -d --name web1 --hostname web1 --privileged --cgroupns=private \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker exec -it web1 bash -c 'umask 022; cd; exec bash'
```

It runs systemd, so services work as on a real machine. That needs `--privileged`, which gives it
much power over your computer: use it to practise, not to run things you do not trust. Leave the
shell with `exit`, and delete the machine with `docker rm -f web1`.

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

Now build Caravel, which takes a few minutes, and copy it to a place every user can run it
from:

```sh
git clone https://github.com/caravel-io/caravel
cargo install --path caravel
sudo install -m 0755 ~/.cargo/bin/caravel /usr/local/bin/caravel
```

To upgrade, run `git pull` in the `caravel` directory and repeat the `cargo install` and
`sudo install` commands.

Next: [your first manifest](first-manifest.md).
