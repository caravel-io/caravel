# Getting started

## Build

Caravel is built from source. You need Rust, a C++ compiler (for Luau) and
[fact-rs](https://github.com/caravel-io/fact-rs) checked out beside `caravel`.

```sh
git clone https://github.com/caravel-io/fact-rs
git clone https://github.com/caravel-io/caravel
cd caravel
cargo build --release      # binary in target/release/caravel
```

## Write a manifest

Save this as `site.cvl`:

```lua
caravel.core.Package{ name = "nginx", refresh = true }

local web = caravel.core.Service{ name = "nginx", ensure = "running", enable = true }

caravel.core.File{
  path = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; location / { return 200 'ok'; } }\n",
  on_change = web.reload,
}
```

## Preview, then apply

```sh
caravel apply site.cvl --check --diff           # changes nothing
sudo caravel apply site.cvl --report run.json   # applies and writes a report
```

Run it again: a good manifest reports `0 changed` the second time.

`--check` still runs `unless` and `onlyif` commands, so they must not change anything.
The run stops at the first failure.
