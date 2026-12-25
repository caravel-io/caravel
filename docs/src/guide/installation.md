# Installation

## From source

No release has been published yet, so build Caravel yourself. You need
[Rust](https://rustup.rs), a C++ compiler (for Luau) and Git. `caravel` and
[`fact-rs`](https://github.com/caravel-io/fact-rs), which gathers facts, must sit side by
side:

```sh
git clone https://github.com/caravel-io/fact-rs
git clone https://github.com/lcrownover/caravel
cargo install --path caravel
```

Check that it worked:

```sh
caravel --version
```

## From a release

These will work once releases are published. They cover Linux (glibc 2.28 or newer) and
macOS, on x86_64 and ARM.

```sh
curl -fsSL \
  https://raw.githubusercontent.com/lcrownover/caravel/main/install.sh \
  | sh
```

`CARAVEL_VERSION` picks a version and `CARAVEL_INSTALL_DIR` chooses where it goes.

Linux releases also include `.deb` and `.rpm` packages:

```sh
sudo apt install ./caravel_0.1.0-1_amd64.deb
sudo dnf install ./caravel-0.1.0-1.x86_64.rpm
```
