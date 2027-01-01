# Extras

`caravel.core` has what nearly every server needs. `caravel.extras` has resources that save you some work, and that you could also
do with those of core. They come with Caravel, so there is nothing to install, and you use them in the same way:

```lua,ignore
caravel.extras.IniSetting{
  path    = "/etc/php/8.4/fpm/php.ini",
  section = "PHP",
  key     = "memory_limit",
  value   = "256M",
}
```

| Resource | What it does |
|---|---|
| [`FileBlock`](../reference/extras/fileblock.md) | Several lines, between two marker comments, in a file that something else owns |
| [`IniSetting`](../reference/extras/inisetting.md) | One setting of an INI file, such as `php.ini` |
| [`JsonSetting`](../reference/extras/jsonsetting.md) | One value in a JSON file, such as Docker's `daemon.json` |
| [`KernelModule`](../reference/extras/kernelmodule.md) | Load a kernel module now and at every start, or keep it from being loaded |
| [`KnownHost`](../reference/extras/knownhost.md) | The SSH keys of another server, so that `ssh` and `git` know it |
| [`LogRotate`](../reference/extras/logrotate.md) | Rotation for the logs of an application |
| [`SudoRule`](../reference/extras/sudorule.md) | Which commands a user or group may run with `sudo` |
| [`Tidy`](../reference/extras/tidy.md) | Delete files in a folder by their age, size or name |

Each name leads to the page with all parameters. `caravel module docs extras` prints these pages for the version that you
have, and your [editor](editor.md) shows them when you hover over a name.

## Examples of extras

Let the web admins reload nginx, without a password. `SudoRule` has `visudo` check the rule before it is put in place:

```lua,ignore
caravel.core.Package{
  name = "sudo",
}
caravel.core.Group{
  name = "web-admins",
}
caravel.extras.SudoRule{
  name     = "web-admins",
  group    = "web-admins",
  commands = { "/usr/bin/systemctl reload nginx" },
  password = false,
}
```

Limit the logs of containers, and leave the other settings of Docker as they are:

```lua,ignore
local docker = caravel.core.Service{
  name = "docker",
}
caravel.extras.JsonSetting{
  path      = "/etc/docker/daemon.json",
  key       = { "log-opts", "max-size" },
  value     = "10m",
  on_change = docker.restart,
}
```

Delete backups that are older than 30 days. Nothing keeps a copy, so look at `--check --verbose` first:

```lua,ignore
caravel.extras.Tidy{
  path  = "/var/backups/app",
  names = { "*.tar.gz" },
  age   = "30d",
}
```

## Use another version of the extras, or none

The extras are a [module](using-modules.md) with a [repository of its own](https://github.com/caravel-io/caravel-extras). To
use another version than the one in Caravel, for example to try a change, list it in `Caravel.toml` as you would any other module.
The project then uses that one:

```toml
[dependencies]
extras = { path = "/path/to/caravel-extras" }
```

If you compile Caravel yourself, `cargo build --release --no-default-features` leaves the extras out.
