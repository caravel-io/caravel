# Caravel

Configuration management with resources written in Rust and manifests written in
[Luau](https://luau.org). Early development. Manages Linux (apt or dnf, systemd); files,
commands and facts also work on macOS.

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
<https://caravel-io.github.io/caravel/>; to preview it locally, run
`npm ci && npm run dev` in `site/` (needs Node 22.23 or newer).

## Release

Set the version in `Cargo.toml`, then push a matching tag:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

CI tests and builds Linux (x86_64 and ARM) and macOS (Apple silicon), and creates a GitHub release with
archives, `.deb` and `.rpm`. Start the Release workflow by hand first to rehearse it: that
publishes nothing.

With the release's checksums in `dist/`, `scripts/homebrew.sh 0.1.0` prints a Homebrew formula.

## Develop

A C++ compiler is needed to build Luau.

```sh
cargo test                  # unit and end-to-end tests, no root needed
cargo run --example gendocs # after changing anything the reference documents
tests/distro/run.sh         # the resources on every supported Linux, needs Docker
```

[docs/dev/ARCHITECTURE.md](docs/dev/ARCHITECTURE.md) explains how the code is laid out and how
to add a resource.

## License

[Apache-2.0](LICENSE).
