# Reacting to changes

Every resource accepts `on_change`: a function, or a list of functions, to run once
each **at the end of the run** if that resource changed. Services provide `reload` and
`restart`.

```lua
local web = caravel.core.Service{ name = "nginx", ensure = "running" }
caravel.core.File{ path = "/etc/nginx/nginx.conf", source = "nginx.conf", on_change = web.reload }
caravel.core.File{ path = "/etc/nginx/conf.d/a.conf", source = "a.conf", on_change = web.reload }
```

- Write `on_change = web.reload`, without parentheses. Two changed files reload once.
- A queued restart replaces a queued reload of the same service.
- If the run fails, queued functions do not run and are reported as `skipped`. The next
  run sees no change, so reload by hand.

## Acting right away

Calling `web.restart()` or `web.reload()` runs immediately, every time.

```lua
local conf = caravel.core.File{ path = "/etc/nginx/nginx.conf", source = "nginx.conf" }
local web = caravel.core.Service{ name = "nginx", ensure = "running" }
if conf.changed then
  web.reload()
end
```

A service can also decide when it is declared, from a list of booleans: it acts if any
is true, and does nothing more if this declaration is what started it.

```lua
local conf = caravel.core.File{ path = "/etc/nginx/nginx.conf", source = "nginx.conf" }
caravel.core.Service{ name = "nginx", ensure = "running", reload_if = { conf.changed } }
```

Neither restart nor reload starts a stopped service; `ensure = "running"` does that.
