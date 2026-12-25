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
- Unknown resource fields are errors.
- `mode` is an octal string: `mode = "0644"`.
- Declaring a File, Package or Service twice is an error, even with identical settings.
- Every declaration **manages** its resource. `File{path = p}` creates `p` if missing.
  There is no read-only lookup, so do not declare something just to inspect it.

## Resources

Each call returns the resource's properties after the run (current ones in `--check`),
plus `changed`: true if it changed, or would change.

### caravel.core.File

| Field | Meaning |
|---|---|
| `path` | Required, absolute. |
| `ensure` | `"present"` (default), `"absent"`, `"directory"`. |
| `content` | Text of the file. Not with `source`. |
| `source` | File to copy; relative to the manifest's directory. |
| `owner`, `group` | Names. |
| `mode` | Octal string. New files default to `"0644"`, directories to `"0755"`. |

Parent directories are not created: declare them first. `"absent"` removes only empty
directories. A symlink is never written through: declare its target.

Returns `path`, `ensure`, `owner`, `group`, `mode`, and for files `size`, `sha256`,
`content` (text up to 1 MiB).

### caravel.core.Package

| Field | Meaning |
|---|---|
| `name` | Required. |
| `ensure` | `"present"` (default), `"absent"`, `"latest"`. |

Uses apt or dnf. It does not refresh the package index; run `apt-get update` with an
`Exec` if needed. Returns `name`, `ensure`, `version`.

### caravel.core.Service

| Field | Meaning |
|---|---|
| `name` | Required. A systemd unit. |
| `ensure` | `"running"` or `"stopped"`. Left alone if omitted. |
| `enable` | Boolean, start at boot. Left alone if omitted. |

Returns `name`, `ensure`, `enable`.

### caravel.core.Exec

| Field | Meaning |
|---|---|
| `command` | Required. Run with `/bin/sh -c`. |
| `creates` | Skip if this absolute path exists. |
| `unless` | Skip if this command succeeds. |
| `onlyif` | Skip unless this command succeeds. |
| `cwd` | Working directory. |

Runs every time unless a guard skips it, so add a guard or trigger it from `changed`.
Returns `command`, and when it ran `exit_code`, `stdout`, `stderr`. Those three are
`nil` in `--check` or when skipped, so guard against `nil` before using them.

## Facts

The global `facts` holds system information, for example `facts.os.id` (`"debian"`,
`"ubuntu"`, `"rhel"`, `"rocky"`), `facts.kernel.arch`, `facts.network.hostname`.
`caravel apply --report` includes all of them.

## Example

```lua
local core = caravel.core
local packages = { debian = "nginx", ubuntu = "nginx", rocky = "nginx", rhel = "nginx" }

core.Package{ name = assert(packages[facts.os.id], "unsupported OS: " .. facts.os.id) }

local conf = core.File{
  path = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; location / { return 200 'ok'; } }\n",
  mode = "0644",
}

core.Service{ name = "nginx", ensure = "running", enable = true }

if conf.changed then
  core.Exec{ command = "systemctl reload nginx" }
end
```

## Run reports

`--report` writes JSON: `status` is `unchanged`, `changed`, `would_change` or `failed`;
`error` explains a failure; `resources[]` lists each declaration with `type`, `name`,
`line`, `status`, `changes[]` (`property`, `old`, `new`) and `error`. File content
appears only as SHA-256. Command text and error output are recorded, so keep secrets
out of them.
