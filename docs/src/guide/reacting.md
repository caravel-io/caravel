# Reacting to changes

Often something should happen only when something else changed, such as reloading a
server after editing its configuration.

## `reload_if` and `restart_if`

Declare the files first and the service after them, and give the service a list of booleans. It acts if any
of them is true:

```lua
local conf = caravel.core.File{
  path   = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
}

local site = caravel.core.File{
  path   = "/etc/nginx/conf.d/a.conf",
  source = "a.conf",
}

caravel.core.Service{
  name      = "nginx",
  ensure    = "running",
  reload_if = { conf.changed, site.changed },
}
```

A run goes from top to bottom, so when it gets to the service, all its files are in place, and `changed` says for
each whether this run changed it. The service is reloaded there and then, once, however many files changed. If it
was not running, `ensure = "running"` starts it, and it reads the new files anyway.

This order also works on a new machine, where the service may not start without its files: declare the `Package`,
then each `File`, then the `Service`.

If a run stops between a file and the service, Caravel remembers that the service has not seen the new file yet. The next run that
gets to the service reloads it, even though the file has not changed again. The same goes for a reload that fails.
Caravel remembers this for `reload_if` and `restart_if`, and not for an `if` of your own.

What a declaration returns, such as `conf`, can only be read. Assigning to it, as in `conf.mode = "0600"`, is an error. To
change the file, declare it again.

`changed` is one kind of boolean. Any other works too, as in `restart_if = { conf.changed, conf.owner ~= "root" }`.

## `on_change`

Sometimes the service comes first, or is in another file than what it depends on. Then the change can point at the
service instead. Every resource accepts `on_change`, one of the [metaparameters](resources.md#metaparameters): a
function, or a list of functions, to run if it changed. Each runs **once, at the end of the run**, however many resources asked for it.

```lua
local web = caravel.core.Service{
  name   = "nginx",
  ensure = "running",
}

caravel.core.File{
  path      = "/etc/nginx/nginx.conf",
  source    = "nginx.conf",
  on_change = web.reload,
}

caravel.core.File{
  path      = "/etc/nginx/conf.d/a.conf",
  source    = "a.conf",
  on_change = web.reload,
}
```

A list runs in its order. Here the certificate is used by both services:

```lua
local web = caravel.core.Service{
  name = "nginx",
}
local mail = caravel.core.Service{
  name = "postfix",
}

caravel.core.File{
  path      = "/etc/ssl/certs/example.pem",
  source    = "example.pem",
  on_change = { web.reload, mail.reload },
}
```

Any function works:

```lua
local function rebuild()
  caravel.core.Exec{
    command = "newaliases",
  }
end

caravel.core.File{
  path      = "/etc/aliases",
  content   = "root: admin\n",
  on_change = rebuild,
}
```

### Run a command after a change

An `Exec` normally runs where it is declared. With `on_demand = true` it waits until something
calls its `run` method:

```lua
local web = caravel.core.Service{
  name = "myapp",
}

local build = caravel.core.Exec{
  name      = "build myapp",
  command   = "make install",
  cwd       = "/srv/myapp",
  on_demand = true,
  on_change = web.restart,
}

caravel.core.File{
  path      = "/srv/myapp/config.h",
  source    = "config.h",
  on_change = build.run,
}
```

When `config.h` changes, the build runs, and because it ran, the service restarts. Guards
such as `creates` and `unless` still apply, and `build.stdout` has the output after a run.

### Details of `on_change`

- If something that runs at the end queues a function that has already run, that function
  runs once more, after it. So a service is always restarted after the last build.
- A queued restart replaces a queued reload of the same service.
- If the run fails or is stopped, queued functions do not run, and the report lists them as
  `skipped`. Caravel remembers this, and the next run that gets to the end does them, even though
  the file has not changed again. The same goes for a reload that fails.

## Call `restart` or `reload` directly

`web.restart()`, `web.reload()` and an `Exec`'s `run()`, with parentheses, run immediately
every time:

```lua
local conf = caravel.core.File{
  path   = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
}

local web = caravel.core.Service{
  name   = "nginx",
  ensure = "running",
}
if conf.changed then
  web.reload()
end
```

Neither restart nor reload starts a stopped service, which is what `ensure = "running"` is for.

## Restart a service in every run

`ensure = "restarted"` and `ensure = "reloaded"` restart or reload a service each time the manifest runs, whether
or not anything changed. They are meant for a manifest that you run by hand, such as one for maintenance. If the
[agent](agent.md) runs it, the service is restarted every 30 minutes.

```lua
caravel.core.Service{
  name   = "nginx",
  ensure = "restarted",
}
```

## Choose between `restart_if` and `on_change`

| You want to | Use |
|---|---|
| Reload or restart a service after its files | `reload_if` or `restart_if` |
| React to a change in another file, or with something else than a service | `on_change` |
| Decide in Lua | `if conf.changed then ... end` |
| Restart on every run | `ensure = "restarted"` |
