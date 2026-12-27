# Reacting to changes

Often something should happen only when something else changed, such as reloading a
server after editing its configuration.

## `on_change`

Every resource accepts `on_change`: a function, or a list of functions, to run if it
changed. Each runs **once, at the end of the run**, however many resources asked for it.

```lua
local web = caravel.core.Service{
  name = "nginx",
  ensure = "running",
}

caravel.core.File{
  path = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
  on_change = web.reload,
}

caravel.core.File{
  path = "/etc/nginx/conf.d/a.conf",
  source = "a.conf",
  on_change = web.reload,
}
```

Any function works:

```lua
local function rebuild()
  caravel.core.Exec{ command = "newaliases" }
end

caravel.core.File{
  path = "/etc/aliases",
  content = "root: admin\n",
  on_change = rebuild,
}
```

### Running a command

An `Exec` normally runs where it is declared. With `manual = true` it waits until something
calls its `run` method:

```lua
local web = caravel.core.Service{
  name = "myapp",
}

local build = caravel.core.Exec{
  name = "build myapp",
  command = "make install",
  cwd = "/srv/myapp",
  manual = true,
  on_change = web.restart,
}

caravel.core.File{
  path = "/srv/myapp/config.h",
  source = "config.h",
  on_change = build.run,
}
```

When `config.h` changes, the build runs, and because it ran, the service restarts. Guards
such as `creates` and `unless` still apply, and `build.stdout` has the output after a run.

### Good to know

- If something that runs at the end queues a function that has already run, that function
  runs once more, after it. So a service is always restarted after the last build.
- A queued restart replaces a queued reload of the same service.
- If the run fails or is stopped, queued functions do not run, and the report lists them as
  `skipped`. Caravel remembers this, and the next run that gets to the end does them, even though
  the file has not changed again. The same goes for a reload that fails.

## `reload_if` and `restart_if`

When the service is declared after the files, give it a list of booleans. It acts if any
is true:

```lua
local conf = caravel.core.File{
  path = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
}

caravel.core.Service{
  name = "nginx",
  ensure = "running",
  reload_if = { conf.changed },
}
```

Prefer `on_change` where you can. If a run stops between the file and the service, Caravel does not
remember the reload that `reload_if` asks for, nor one in an `if`.

## Calling an action

`web.restart()`, `web.reload()` and an `Exec`'s `run()`, with parentheses, run immediately
every time:

```lua
local conf = caravel.core.File{
  path = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
}

local web = caravel.core.Service{
  name = "nginx",
  ensure = "running",
}
if conf.changed then
  web.reload()
end
```

Neither restart nor reload starts a stopped service. Use `ensure = "running"` for that.
