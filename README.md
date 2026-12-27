# Caravel

Configuration management with resources written in Rust and manifests written in
[Luau](https://luau.org). Describe how a machine should be, and Caravel makes it so:

```lua
local web = caravel.core.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
}

for _, site in ipairs({ "blog", "docs" }) do
  caravel.core.File{
    path = `/etc/nginx/conf.d/{site}.conf`,
    source = `files/{site}.conf`,
    on_change = web.reload,
  }
end
```

```text
$ sudo caravel apply .
changed: File /etc/nginx/conf.d/docs.conf (created)
changed: Service nginx (reloaded)
4 resources: 2 unchanged, 2 changed in 1.3 s
```

- **[Resources](docs/src/guide/resources.md)** for files, packages, services, users, SSH keys,
  schedules, mounts and more. A misspelled parameter is an error.
- **[Preview](docs/src/guide/running-safely.md)** with `--check --diff`, and get a JSON report of
  every run.
- **[Modules](docs/src/guide/modules.md)**: write resources of your own in Luau, or use one from
  git. Your editor documents and completes them like the built-in ones.
- **[Templates](docs/src/guide/templates.md)** in Luau, and
  **[secrets](docs/src/guide/secrets.md)** that you can commit, as each host can read only its own.
- **[An agent](docs/src/guide/agent.md)** that applies the code in your git repository every 30
  minutes.
- **One program**, with nothing else to install.

Caravel is in early development. It manages Linux with systemd, and apt or dnf; files, commands
and facts also work on macOS. A server is planned.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh | sudo sh
```

There are also [packages](https://github.com/caravel-io/caravel/releases) and
[other ways](docs/src/guide/installation.md). Then try
[your first manifest](docs/src/guide/first-manifest.md), which takes five minutes.

## Documentation

[**The Caravel Book**](https://caravel-io.github.io/caravel/) teaches Caravel from installation
on, and ends with a reference generated from the source. Its text is in
[docs/src](docs/src/introduction.md); to preview the website, run `npm ci && npm run dev` in
`site/` (needs Node 22.23 or newer).

## Develop

A C++ compiler is needed to build Luau.

```sh
cargo test                  # unit and end-to-end tests, no root needed
cargo run --example gendocs # after changing anything the reference documents
tests/distro/run.sh newest  # the resources on the newest Linux systems, needs Docker
tests/distro/run.sh         # the same on every supported one, before a release
```

[docs/dev/ARCHITECTURE.md](docs/dev/ARCHITECTURE.md) explains how the code is laid out and how
to add a resource.

## Release

Set the version in `Cargo.toml`, then push a matching tag:

```sh
git tag v0.3.1 && git push origin v0.3.1
```

CI tests and builds Linux (x86_64 and ARM) and macOS (Apple silicon), and creates a GitHub
release with archives, `.deb` and `.rpm`. Start the Release workflow by hand first to rehearse
it: that publishes nothing.

With the release's checksums in `dist/`, `scripts/homebrew.sh 0.3.1` prints a Homebrew formula.

## License

[Apache-2.0](LICENSE).
