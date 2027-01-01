# Caravel

Caravel is a configuration management tool for Linux servers. A manifest declares the packages, files,
services and users of a host, and Caravel changes what differs. An agent does this on a schedule.

Caravel is a single program, written in Rust. Manifests are written in [Luau](https://luau.org), a
dialect of Lua.

This manifest installs nginx, configures it, and keeps it running:

```lua
caravel.core.Package{
  name = "nginx",
}

local conf = caravel.core.File{
  path   = "/etc/nginx/conf.d/blog.conf",
  source = "files/blog.conf",
}

caravel.core.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/conf.d/blog.conf (content)
changed: Service nginx (reloaded)
3 resources: 1 unchanged, 2 changed in 1.3 s
```

- **[Resources](docs/src/guide/resources.md)** for files, packages, services, users, SSH keys,
  schedules, mounts, kernel settings, SELinux and more. A misspelled parameter is an error.
- **[Preview](docs/src/guide/running-safely.md)** with `--check --diff`, and get a JSON report of
  every run.
- **[History](docs/src/guide/history.md)**: Caravel keeps the old version of each file that it
  replaces or deletes, and can put it back.
- **[Using](docs/src/guide/using-modules.md) and [writing](docs/src/guide/modules.md) modules**: write resources of your own in Luau or in Rust, or use
  one from git. Your editor documents and completes them like the built-in ones.
- **[Templates](docs/src/guide/templates.md)** in Luau, and
  **[secrets](docs/src/guide/secrets.md)** that you can commit, as each host can read only its own.
- **[An agent](docs/src/guide/agent.md)** that applies the code in your git repository on a schedule,
  every 30 minutes unless you change it. It needs no server.
- **[A server](docs/src/server/introduction.md)**, if you want one, that lists your hosts, keeps the
  reports of their runs, and runs commands on them.
- **One program** on each host. It only needs `git` there if your code or modules come from git.

Caravel is in early development. It manages Linux with systemd, and apt or dnf.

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
tests/distro/run.sh         # the same on two versions of RHEL and two of Debian, before a release
tests/distro/run.sh all     # the same on every supported one
```

[docs/dev/DIAGRAMS.md](docs/dev/DIAGRAMS.md) shows how the parts are connected, and
[docs/dev/ARCHITECTURE.md](docs/dev/ARCHITECTURE.md) explains how the code is laid out and how
to add a resource.

## Release

Set the version in `Cargo.toml`, then push a matching tag:

```sh
git tag v0.9.0 && git push origin v0.9.0
```

The website shows the book of the latest release, and changes when a release is done.

CI tests and builds Linux (x86_64 and ARM), and creates the draft of a GitHub release with archives, `.deb` and `.rpm`,
which has to be signed: see [RELEASING.md](docs/dev/RELEASING.md). Start the Release workflow by hand first to rehearse
it: that publishes nothing.

## License

Caravel itself and `caravel-devkit` are under [Apache-2.0](LICENSE). The server, in `server/`, is under
[AGPL-3.0](server/LICENSE).
