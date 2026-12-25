# Resources

A resource is one thing on a host that Caravel manages. There are four:

| Resource | Manages |
|---|---|
| [`File`](../reference/file.md) | Files, directories and symbolic links |
| [`Package`](../reference/package.md) | apt and dnf packages |
| [`Service`](../reference/service.md) | systemd services |
| [`Exec`](../reference/exec.md) | A command, for everything else |

## Declaring

A declaration is a function call with a table of parameters:

```lua
caravel.core.File{
  path = "/tmp/notes",
  content = "remember the anchor\n",
  mode = "0600",
}
```

It takes effect immediately, before the next line runs. Order matters: declare the
directory before the file inside it, and the package before its service.

## Every declaration manages something

`ensure` has a default, so declaring a file or package creates or installs it if it is
missing. There is no read-only lookup. A bare `Service` is the exception: it changes
nothing unless you set `ensure` or `enable`.

You may declare a given file, package or service only once in a run. A second
declaration is an error, because two could disagree.

## Handles

A declaration returns a handle describing the resource afterwards, plus `changed`:

```lua
local notes = caravel.core.File{ path = "/tmp/notes" }
print(notes.owner, notes.mode, notes.changed)
```

```lua
local nginx = caravel.core.Package{ name = "nginx" }
if nginx.changed then
  print("installed " .. tostring(nginx.version))
end
```

## Commands

`Exec` is for work no other resource covers. Caravel cannot tell whether a command has
already done its job, so it runs every time unless a **guard** says to skip:

```lua
caravel.core.Exec{
  command = "date > /tmp/first-run",
  creates = "/tmp/first-run",
}
```

The guards are `creates` (skip if a path exists), `unless` (skip if a command succeeds)
and `onlyif` (skip if a command fails). Guard commands also run in check mode, so they
must not change anything.

A command gets a fixed environment, not your shell's. Add variables with `environment`,
and see the [reference](../reference/exec.md) for timeouts, retries and exit codes.
