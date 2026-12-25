---
name: caravel
description: Write, check and debug Caravel configuration management manifests (.cvl files) and read Caravel run reports. Use when a task involves `caravel apply`, a .cvl file, or configuring a Linux host with Caravel.
---

# Caravel

Caravel configures a Linux host from a manifest: a Luau script with the `.cvl`
extension. Resources run immediately, top to bottom, and the first failure stops the run.

## Workflow

1. Write the manifest.
2. Preview it: `caravel apply site.cvl --check --diff`. Nothing is changed.
3. Apply only when the user asks for it: `sudo caravel apply site.cvl --report run.json`.
4. Run it again. A well-written manifest reports 0 changed the second time.

Never apply a manifest to a machine just to test it; use `--check`. `onlyif` and
`unless` commands do run during `--check`, so they must not change anything.

## Language rules

- Luau, not PUC Lua. There is no `io` library, `os.execute`, or `require` (not yet).
- `ensure` values are strings: `ensure = "present"`. A bare `present` is an error.
- Reading an undefined variable is an error.
- Unknown resource fields are errors. So is reading a property a resource or `facts`
  does not have (`conf.chagned`).
- `mode` is an octal string: `mode = "0644"`.
- Declaring a File, Package or Service twice is an error, even with identical settings.
  Each name in a Package `names` list counts.
- Every declaration **manages** its resource. `File{path = p}` creates `p` if missing.
  There is no read-only lookup, so do not declare something just to inspect it.
- In `--check`, something missing (a parent directory, user, source, package or unit) is
  an error unless an earlier step would change, in which case it reports "would change".

## Reacting to changes

Every resource accepts `on_change`: a function, or a list of functions, run **once each
at the end of the run** if that resource changed. Service handles provide two:

```lua
local web = caravel.core.Service{ name = "nginx", ensure = "running" }
caravel.core.File{ path = "/etc/nginx/nginx.conf", source = "nginx.conf", on_change = web.reload }
caravel.core.File{ path = "/etc/nginx/conf.d/a.conf", source = "a.conf", on_change = web.reload }
```

- `web.reload` is queued, not called: write no parentheses. Ten files reload once.
- A queued restart replaces a queued reload of the same service.
- If the run fails, queued functions are not run and are reported as `skipped`. The next
  run sees no change, so reload by hand.
- Calling `web.restart()` or `web.reload()` runs immediately, every time it is called.
- Neither ever starts a stopped service; `ensure = "running"` does that.

A Service can also decide at declaration time, from a list of **booleans**:
`reload_if = {a.changed, b.changed}` or `restart_if = {...}`. It acts if any is true,
and does nothing more if this declaration is what started the service.

## Resources

Each call returns the resource's properties after the run (current ones in `--check`),
plus `changed`: true if it changed, or would change.

### caravel.core.File

| Field | Meaning |
|---|---|
| `path` | Required, absolute. |
| `ensure` | `"present"` (default), `"directory"`, `"absent"`, `"link"`. |
| `content` | Text of the file. Not with `source`. |
| `source` | File to copy; relative to the manifest's directory. |
| `owner`, `group` | Names. |
| `mode` | Octal string. New files default to `"0644"`, directories to `"0755"`. |
| `target` | Where a link points. Required with `ensure = "link"`. |
| `validate` | Command that must succeed before new content is put in place. `%s` is the candidate file; do not quote it. Not run in `--check`. |
| `sensitive` | Boolean. No diff, and no content hashes in the report. |
| `replace` | `false` writes content only when the file does not exist. |

Parent directories are not created: declare them first. `"absent"` removes only empty
directories. A symlink is never written through: declare its target. A link does not
replace a file or directory: declare it absent first, in an earlier run or with `Exec`.
Changing owner or group clears setuid and setgid unless `mode` sets them.

```lua
caravel.core.File{ path = "/etc/sudoers.d/ops", content = "%ops ALL=(ALL) ALL\n",
                   mode = "0440", validate = "visudo -cf %s" }
```

Returns `path`, `ensure`, `owner`, `group`, `mode`, `target` (links), and for files
`size`, `sha256`, `content` (text files up to 1 MiB).

### caravel.core.Package

| Field | Meaning |
|---|---|
| `name` | One package. Exactly one of `name` and `names`. |
| `names` | A list, installed or removed together. |
| `ensure` | `"present"` (default), `"absent"`, `"latest"`. |
| `version` | Exact version or a prefix such as `"1.26.*"`. Single `name` only. May downgrade. |
| `refresh` | `true` refreshes the index first, when something is missing or `"latest"`. Never in `--check`. |

Uses apt or dnf. Names must be real packages; a virtual name is an error that lists the
providers. Installing or removing can remove other packages, as the native tool decides.
A held package that would change is an error. Returns `name` and `version`, or `names`
and `versions` (a table by name), plus `ensure`.

### caravel.core.Service

| Field | Meaning |
|---|---|
| `name` | Required. A systemd unit (for templates, an instance). |
| `ensure` | `"running"` or `"stopped"`. Left alone if omitted. |
| `enable` | Boolean, start at boot. Left alone if omitted. |
| `reload_if` | List of booleans; reload if any is true. |
| `restart_if` | List of booleans; restart if any is true. Wins over `reload_if`. |

After starting, the service must still be running a second later. An edited unit file
is reloaded (`daemon-reload`) before a start, enable, restart or reload. Returns `name`,
`ensure`, `enable`, `masked`, `pid`, `description`, and the methods `restart` and
`reload`. The handle is updated after either is called.

### caravel.core.Exec

| Field | Meaning |
|---|---|
| `command` | Required. Run with `/bin/sh -c`. |
| `name` | Shown in output and reports instead of the command. |
| `creates` | Skip if this absolute path exists. |
| `unless` | Skip if this command succeeds. |
| `onlyif` | Skip unless this command succeeds. |
| `cwd` | Absolute working directory; `/` if omitted. |
| `environment` | Table of extra variables. |
| `returns` | List of exit codes that are success; default `{0}`. |
| `timeout` | Seconds per attempt, default 300; `0` disables. Also applies to guards. |
| `tries` | Total attempts, default 1. |
| `delay` | Seconds between attempts. |
| `sensitive` | Boolean. Command and output are kept off the screen and out of reports. |

Runs every time unless a guard skips it, so add a guard or trigger it from `changed`.
The environment is not inherited: only fixed `PATH`, `HOME`, `LANG` and `LC_ALL`, plus
`environment`. Put secrets there, not in `command`.

A guard that exits 126 or 127 (not found, not executable) fails the run. On Debian and
Ubuntu `command -v` exits 127 for a missing tool, so test for a tool with
`onlyif = "command -v x >/dev/null || exit 1"`. The shell has no `pipefail`.

Returns `command`, and when it ran `exit_code`, `stdout`, `stderr` (first 1 MiB). Those
three are `nil` in `--check` or when skipped.

## Facts

The global `facts` holds system information, for example `facts.os.id` (`"debian"`,
`"ubuntu"`, `"rhel"`, `"rocky"`), `facts.kernel.arch`, `facts.network.hostname`.
`caravel apply --report` includes all of them.

## Example

```lua
local core = caravel.core
local packages = { debian = "nginx", ubuntu = "nginx", rocky = "nginx", rhel = "nginx" }

core.Package{
  name = assert(packages[facts.os.id], "unsupported OS: " .. facts.os.id),
  refresh = true,
}

local conf = core.File{
  path = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; location / { return 200 'ok'; } }\n",
  mode = "0644",
}

core.Service{
  name = "nginx", ensure = "running", enable = true,
  reload_if = { conf.changed },
}
```

## Run reports

`--report` writes JSON: `status` is `unchanged`, `changed`, `would_change`, `failed` or
`skipped`;
`error` explains a failure; `resources[]` lists each declaration with `type`, `name`,
`line`, `status`, `changes[]` (`property`, `item`, `old`, `new`) and `error`. File content
appears only as SHA-256. Command text and error output are recorded unless the resource
sets `sensitive`.
