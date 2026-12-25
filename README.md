# Caravel

Configuration management with resources written in Rust and manifests written in
[Luau](https://luau.org). Early development. Manages Linux (apt or dnf, systemd); files, commands and facts also work
on macOS.

```lua
for i = 1, 10 do
  caravel.core.File{
    path = "/tmp/file" .. i .. ".txt",
    content = "hello world\n",
  }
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

Config files can be built from [templates](docs/src/guide/templates.md) written in Luau.

Secrets can be committed encrypted, each host able to read only its own:
see [Data and secrets](docs/src/guide/secrets.md).

## Documentation

[**The Caravel Book**](docs/src/introduction.md) teaches Caravel from installation on, and
ends with a reference generated from the source. It is published at
<https://lcrownover.github.io/caravel/>; build it locally with `mdbook serve docs`.

## Release

Set the version in `Cargo.toml`, then push a matching tag:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

CI tests, builds Linux (x86_64 and ARM) and creates a GitHub release with archives, `.deb`
and `.rpm`. When it has finished, add the macOS builds from a Mac:

```sh
scripts/release-macos.sh v0.1.0
```

Then `scripts/homebrew.sh 0.1.0` prints a Homebrew formula.

## Develop

Expects [fact-rs](https://github.com/caravel-io/fact-rs) checked out at `../fact-rs`.
A C++ compiler is needed to build Luau.

```sh
cargo test                  # unit and end-to-end tests, no root needed
cargo run --example gendocs # after changing anything the reference documents
tests/distro/run.sh         # Package and Service on Debian and Rocky, needs Docker
```

## License

[Apache-2.0](LICENSE).
