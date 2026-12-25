# Installing

Releases cover Linux (glibc 2.28 or newer) and macOS, on x86_64 and ARM. On macOS,
`File` and `Exec` work; `Package` and `Service` manage Linux only.

## Install script

```sh
curl -fsSL https://raw.githubusercontent.com/lcrownover/caravel/main/install.sh | sh
```

Set `CARAVEL_VERSION` to pick a release, or `CARAVEL_INSTALL_DIR` to choose where it goes.

## Linux packages

Download the `.deb` or `.rpm` from the release page:

```sh
sudo apt install ./caravel_0.1.0-1_amd64.deb
sudo dnf install ./caravel-0.1.0-1.x86_64.rpm
```

## From source

Needs Rust, a C++ compiler, and `fact-rs` checked out beside `caravel`:

```sh
cargo build --release
```

## Editor support

See the [Neovim plugin](https://github.com/lcrownover/caravel/tree/main/editors/neovim).
