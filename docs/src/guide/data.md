# Data

Keep values that differ between hosts, or that you change often, apart from the code that uses them. They go in the folder `data/` of a
[project](projects.md).

## Data files

There is no separate data language, and no lookup by itself. A data file is Lua that returns a table, and a profile asks for it with `require`:

```lua,ignore
-- data/web1.cvl
return {
  grog_port = 9090,
}
```

```lua,ignore
-- manifests/profile/grog.cvl
local host = require("data/" .. facts.network.hostname)

caravel.core.File{
  path    = "/etc/grog.conf",
  content = `port = {host.grog_port}\n`,
}
```

A data file only holds values: declaring a resource in one is an error. As it is code, it can use [facts](facts.md) and `if`.

Each `require` of a data file returns a new table, with what is in the file. So a profile can change its copy, and no other profile notices.

## Values for all hosts, and for one

Put what all hosts have in `data/common.cvl`. Facts choose the file of this host, and `caravel.merge` puts them together:

```lua,ignore
local common = require("data/common")
local host = require("data/" .. facts.network.hostname)

local data = caravel.merge(common, host)
```

Values of the host win, also deep inside. Lists are replaced as a whole. Every host needs a file then, which may only have `return {}`.

## Settings for a module

When you use a resource of a [module](modules.md), name each parameter that comes from data:

```lua,ignore
-- manifests/profile/grog.cvl
local host = require("data/" .. facts.network.hostname)

caravel.grog.Server{
  version = "2.1",
  port    = host.grog_port,
  workers = host.grog_workers,
}
```

Whoever reads the profile sees what a host can set. A value that the host does not have is `nil`, which is the same as leaving the parameter
out. So the module uses its default.

If there are very many settings, and a host may change any of them, the data can hold the parameters themselves:

```lua,ignore
-- data/web1.cvl
return {
  grog = {
    port = 9090,
    workers = 8,
  },
}
```

```lua,ignore
-- manifests/profile/grog.cvl
local host = require("data/" .. facts.network.hostname)

caravel.grog.Server(host.grog)
```

The round brackets pass a table that is there already. Every parameter of `caravel.grog.Server` can now be set in the data file, by its own name. A
misspelled one is an error. A host without `grog` gets the defaults, and so does one where the word `grog` itself is misspelled.

To set some of them in the profile, merge them:

```lua,ignore
caravel.grog.Server(caravel.merge({
  version = "2.1",
}, common.grog, host.grog))
```

## JSON, YAML and TOML

Many programs have their settings in one of these. Write them as a table, and have Caravel turn it into
text:

```lua
local conf = caravel.core.File{
  path    = "/etc/docker/daemon.json",
  content = caravel.json.encode({
    ["log-driver"] = "json-file",
    ["log-opts"] = {
      ["max-size"] = "10m",
      ["max-file"] = "3",
    },
  }),
}

caravel.core.Service{
  name       = "docker",
  restart_if = { conf.changed },
}
```

Keys are always in the same order, so the file only changes when the table does. The other way round, you
can use data that another program made:

```lua,ignore
local users = caravel.yaml.decode(caravel.read("data/users.yaml"))
```

| Function | What it gives |
|---|---|
| `caravel.json.encode(value)`, `caravel.json.decode(text)` | JSON from a table, and a table from JSON |
| `caravel.yaml.encode(value)`, `caravel.yaml.decode(text)` | the same for YAML |
| `caravel.toml.encode(value)`, `caravel.toml.decode(text)` | the same for TOML |
| `caravel.read(path)` | the text of a file in the project |
| `caravel.merge(a, b, ...)` | a new table with everything in the given ones; the last one wins, and `nil` is skipped |
| `caravel.base64.encode(text)`, `caravel.base64.decode(text)` | text in base64, and back |
| `caravel.sha256(text)` | the SHA-256 checksum |

Good to know:

- An empty table is written as `{}`. Where a program wants an empty list, use `caravel.json.decode("[]")`.
- `null` becomes `nil`, so its key is not there. A list with `null` in it is an error.
- Dates in TOML become text.
- What you make from a secret is a secret too: it is hidden in the output, and the `File` that it goes into
  is `sensitive`. See the [Secrets](secrets.md) guide, under [Secrets in JSON, YAML and TOML](secrets.md#secrets-in-json-yaml-and-toml).
