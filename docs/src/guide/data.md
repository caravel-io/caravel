# Data

Keep values that differ between hosts, or that you change often, apart from the code that uses them. They go in the folder `data/` of a
[project](projects.md).

## Data files

There is no separate language for data, and Caravel does not look for values by itself. A data file is Lua that returns a table, and a profile asks for it with `require`:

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

## Common data and host data

Put what all hosts have in `data/common.cvl`. Facts choose the file of this host, and `caravel.merge` puts them together:

```lua,ignore
local common = require("data/common")
local host = require("data/" .. facts.network.hostname)

local data = caravel.merge(common, host)
```

Values of the host win, also deep inside. Lists are replaced as a whole.

Every host needs a file then, even if there is nothing in it but `return {}`. Without one, the run stops before it changes anything:

```text
failed: manifests/profile/grog.cvl:2: require("data/web2"): no data/web2.cvl or data/web2/init.cvl in /opt/my-config
```

## Data in layers

Between what all hosts have and what one host has, there can be more layers, such as the system, what a host is for, and where it stands. Each layer is a file, and facts choose
which one a host gets:

```text
data/
  common.cvl            for all hosts
  system/debian.cvl     for one family of systems
  system/redhat.cvl
  role/web.cvl          for what a host is for
  role/db.cvl
  place/oslo.cvl        for where it stands
  place/bergen.cvl
  web1.cvl              for one host
  layers.cvl            puts them together
```

Caravel knows the system of a host. What it is for and where it stands are [facts of your own](facts.md#custom-facts), in a file on that host:

```yaml
# /etc/caravel/facts.d/site.yaml
role: web
place: oslo
```

The layers only have what is different in them:

```lua,ignore
-- data/common.cvl
return {
  ntp = { "ntp.example.org" },
  ssh = {
    port = 22,
    banner = false,
  },
}
```

```lua,ignore
-- data/system/debian.cvl
return {
  ssh = {
    service = "ssh",
  },
}
```

```lua,ignore
-- data/role/web.cvl
return {
  ssh = {
    banner = true,
  },
}
```

```lua,ignore
-- data/place/oslo.cvl
return {
  ntp = { "ntp.oslo.example.org" },
}
```

```lua,ignore
-- data/web1.cvl
return {
  ssh = {
    port = 2222,
  },
}
```

One more file puts them together. What comes later wins, so the order goes from what is true for all hosts to what is true for one:

```lua,ignore
-- data/layers.cvl
local role = facts.role or error("this host has no role: set one in /etc/caravel/facts.d")
local place = facts.place or error("this host has no place: set one in /etc/caravel/facts.d")

return caravel.merge(
  require("data/common"),
  require("data/system/" .. facts.os.family),
  require("data/role/" .. role),
  require("data/place/" .. place),
  require("data/" .. facts.network.hostname)
)
```

A profile then only needs this one file:

```lua,ignore
-- manifests/profile/base.cvl
local data = require("data/layers")

print(caravel.json.encode(data))
```

On `web1`, a Debian host in Oslo, it prints:

```text
{
  "ntp": [
    "ntp.oslo.example.org"
  ],
  "ssh": {
    "banner": true,
    "port": 2222,
    "service": "ssh"
  }
}
```

Each file that the facts of a host lead to has to exist, as in the section above. If a layer has secrets, call [`unseal()`](secrets.md#use-a-secret) on what `require("data/layers")`
returned. Nothing says which file a value came from, so it is best to use no more layers than you need.

## Data for a module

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
