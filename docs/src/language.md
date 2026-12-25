# Writing manifests

Manifests are Luau files ending in `.cvl`. There is no `io` library, `os.execute` or
`os.execute`: change the system through resources. To split code across files, see
[Caravel directories](directories.md).

## Every declaration manages something

`ensure` has a default, so declaring a resource creates it if it is missing. There is
no read-only lookup.

```lua
local sshd = caravel.core.File{ path = "/etc/ssh/sshd_config" }  -- created if missing
print(sshd.owner)
```

A bare `Service` is the exception: it changes nothing.

## Strictness

These stop the run:

- an unknown parameter, or reading a property a resource or `facts` does not have;
- reading an undefined variable, so `ensure = present` without quotes is an error;
- declaring the same file, package or service twice.

## Results and facts

A declaration returns a handle with the resource's properties and `changed`. The global
`facts` describes the system; the [fact-rs README](https://github.com/caravel-io/fact-rs#facts)
lists what it holds. A value that is unknown is `nil`. A section that could not be
gathered prints a warning, and reading it stops the run with the reason.

```lua
local editor = facts.os.id == "rocky" and "vim-enhanced" or "vim"
local package = caravel.core.Package{ name = editor }

if package.changed then
  print("installed " .. editor)
end
```

## Check mode

With `--check` nothing changes, and handles show the system as it is. Something missing
(a parent directory, user, source file, package or unit) is an error, unless an earlier
resource would change: then it may be supplied by then, and is reported as "would
change".
