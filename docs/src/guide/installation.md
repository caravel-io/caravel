# Installation

Caravel is one program, `caravel`. Install it on every machine you want it to manage.

## From source

No release has been published yet, so build Caravel yourself. You need Git, a C and C++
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

Check that it worked:

```sh
caravel --version
```

To upgrade, run `git pull` in the `caravel` directory and repeat the `cargo install` and
`sudo install` commands.

> **`sudo: caravel: command not found`?** On Red Hat family systems `sudo` does not look in
> `/usr/local/bin`. Use `sudo /usr/local/bin/caravel`, or open a root shell with `sudo -i`.

## From a release

These will work once releases are published. They cover Linux (glibc 2.28 or newer) and
macOS, on x86_64 and ARM.

```sh
curl -fsSL \
  https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh \
  | sh
```

`CARAVEL_VERSION` picks a version and `CARAVEL_INSTALL_DIR` chooses where it goes.

Linux releases also include `.deb` and `.rpm` packages:

```sh
sudo apt install ./caravel_0.1.0-1_amd64.deb
sudo dnf install ./caravel-0.1.0-1.x86_64.rpm
```

Next: [your first manifest](first-manifest.md).
