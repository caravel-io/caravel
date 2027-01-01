# Facts

Facts describe the host a manifest is running on: its operating system, hardware and
network. They are in the global `facts` table, and the
[reference](../reference/facts.md) lists them all.

```lua
local family = facts.os.family
local admin_group = if family == "debian" then "sudo" else "wheel"
local os_name, arch = facts.os.pretty_name, facts.kernel.arch
print(`{os_name} on {arch}: admins are in {admin_group}`)
```

## Show the facts of a machine

```sh
caravel facts                 # everything
caravel facts os              # one section
caravel facts os.id           # one value, handy in scripts
caravel facts --output json
```

Run as root to see hardware details such as serial numbers.

## Missing facts

- A value that is unknown, or does not apply, is `nil`.
- A section that could not be read produces a warning, and using it in a manifest stops the run.
- A misspelled name inside a built-in section (`facts.os.idd`) is an error.

To see whether your code also works with the facts of another host, save them there and
[validate with them](projects.md#validate).

## Custom facts

Add your own, such as a host's role, in files in `/etc/caravel/facts.d` on that host:

```yaml
# /etc/caravel/facts.d/role.yaml
pp_role: web
```

```lua
if facts.pp_role == "web" then
  caravel.core.Package{
    name = "nginx",
  }
end
```

A top-level name that no host file provides is `nil`, so a misspelled custom fact is not
caught. If your code needs the fact, it is best to stop the run when it is missing:

```lua,ignore
local role = assert(facts.pp_role, "pp_role is not set on this host")
```

Files ending in `.yaml`, `.yml`, `.json` or `.jsonc` are read. Any other executable file
is run and must print YAML or JSON:

```sh
#!/bin/sh
echo "rack: $(cat /etc/rack)"
```

- Programs run on every collection, `--check` included, for at most 10 seconds. They must
  not change anything.
- A file that someone other than root or the user running Caravel could change is skipped.
- Built-in names such as `os` cannot be replaced.
- A skipped file produces a warning. `caravel facts <name>` shows it when the fact is missing.
- Do not put secrets in facts: they are written to run reports.

To try custom facts without root, point at your own directory with `--facts-dir ./facts.d`.

Repeat `--facts-dir` to use several directories; later ones override earlier ones. They replace
the default directory, so name `/etc/caravel/facts.d` too if you still want it. To always use
another directory on a host, set `facts_dir` in its [settings](../reference/config-toml.md).
