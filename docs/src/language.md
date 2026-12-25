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

- an unknown parameter, or reading a property a resource or a built-in section of `facts` does not have;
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

### Custom facts

Files in `/etc/caravel/facts.d` add your own facts beside the built-in ones:

```yaml
# /etc/caravel/facts.d/role.yaml
pp_role: web
```

```lua
if facts.pp_role == "web" then
  caravel.core.Package{ name = "nginx" }
end
```

- `.yaml`, `.yml`, `.json` and `.jsonc` files are read. JSON may have comments.
- Other executable files are run and must print YAML or JSON. They run in parallel on
  every run, `--check` included, for at most 10 seconds each, so they must not change
  anything.
- The file name does not matter. If two files set the same fact, the last by name wins.
- A file is ignored, with a warning, if it fails, if it sets a built-in name such as `os`,
  or if someone other than root or the user running Caravel could change it.
- Do not put secrets here: facts are written to run reports.

A custom fact a host does not have is `nil`, and so is a misspelled one. Insist where it
matters: `local role = assert(facts.pp_role, "pp_role is not set")`.

## Check mode

With `--check` nothing changes, and handles show the system as it is. Something missing
(a parent directory, user, source file, package or unit) is an error, unless an earlier
resource would change: then it may be supplied by then, and is reported as "would
change".
