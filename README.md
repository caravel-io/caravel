# Caravel

Configuration management with resources written in Rust and manifests written in
[Luau](https://luau.org). Early development; Linux only (apt or dnf, systemd).

```lua
for i = 1, 10 do
  caravel.core.File{ path = "/tmp/file" .. i .. ".txt", content = "hello world\n" }
end

local sshd = caravel.core.File{ path = "/etc/ssh/sshd_config" }
print(sshd.owner)
```

A declaration always manages its resource (`ensure` defaults to `"present"`), so the
second example creates `sshd_config` if it is missing.

## Use

```sh
caravel apply site.cvl --check --diff     # preview
sudo caravel apply site.cvl --report r.json
```

Reload a service when its config changes:

```lua
local web = caravel.core.Service{ name = "nginx", ensure = "running" }
caravel.core.File{ path = "/etc/nginx/nginx.conf", source = "nginx.conf", on_change = web.reload }
```

Resources: `File`, `Exec`, `Package`, `Service`.

The documentation is in [docs/src](docs/src/introduction.md) and builds with
[mdBook](https://rust-lang.github.io/mdBook/): `mdbook serve docs`.

## Install

See [installing](docs/src/install.md).

## Directories

`caravel apply ./my-config` runs a directory containing `init.cvl` or `Caravel.toml`,
with `require` for splitting code across files.

## AI assistants

The skill ships inside the binary. For Claude Code:

```sh
mkdir -p .claude/skills/caravel && caravel skill > .claude/skills/caravel/SKILL.md
```

## Editors

Neovim has a [plugin](editors/neovim/README.md). For other editors, treat `*.cvl` as Luau
and load `caravel types` into luau-lsp.

## Release

Set the version in `Cargo.toml`, then push a matching tag:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

CI tests, cross-builds Linux and macOS (x86_64 and ARM) and creates a GitHub release with
archives, `.deb` and `.rpm`. `scripts/package.sh` does the same build into `dist/`, and
`scripts/homebrew.sh VERSION` prints a formula from it.

## Develop

Expects [fact-rs](https://github.com/caravel-io/fact-rs) checked out at `../fact-rs`.
A C++ compiler is needed to build Luau.

```sh
cargo test                  # unit and end-to-end tests, no root needed
cargo run --example gendocs # after changing a resource or its doc comments
tests/distro/run.sh         # Package and Service on Debian and Rocky, needs Docker
```

## License

[Apache-2.0](LICENSE). The `fact-rs` dependency is currently GPL-2.0-or-later, which
affects how built binaries may be distributed.
