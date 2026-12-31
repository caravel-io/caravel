# Core module review (2026-12-25)

Each resource compared with its Puppet and Ansible equivalents by a separate reviewer.
Everything below is **proposed, not agreed**. "Reproduced" bugs were seen by the reviewer
in containers or a scratch copy. Ansible behavior was checked against its source on GitHub.

## Phase 1: fix bugs

Shared
- One command runner for all resources: output to temp files (not pipes), capped reads,
  timeout, process-group kill, signal forwarding. A report is still written on SIGTERM.
- Lua handles and `facts`: reading a property that can never exist is an error
  (`conf.chagned` is silently `nil` today).

File (security first)
- Critical: path-based `chown` on the temp file follows a swapped symlink (root escalation).
- Critical: changing owner keeps setuid/setgid, so a user's setuid binary can become root's.
- A trailing slash bypasses the symlink guard.
- Rewrites lose xattrs, ACLs, SELinux labels; new directories lose inherited setgid.
- Check mode disagrees with apply: non-empty directory with `absent`, missing parent,
  `source` created by an earlier step.
- Also: bind-mounted files fail with EBUSY; dangling symlink error is unclear.

Exec
- A background child holds the pipes and blocks the run; guards can hang `--check`.
- A misspelled guard command is silent (exit 126/127 treated as "false").
- Missing `cwd` skips guards; relative `cwd` accepted.
- Error message omits stdout.

Package
- `name="xyz."` is treated as a regex by apt and installs other packages.
- Removing or installing can silently remove other packages.
- Virtual names install a provider, then fail every run.
- Half-installed (`iF`, `ri`) packages read as absent.
- apt fails at once on a held dpkg lock.
- Held package with `latest`: check and apply disagree.
- dnf `name="demo-1.0"` downgrades; nonexistent package passes check mode.
- The skill's `apt-get update` advice: it exits 0 when a repository is unreachable.

Service
- Crash-looping unit with `ensure="stopped"` reads as stopped and keeps looping.
- `enabled-runtime` is treated as enabled.
- Masked unit: check says "would change", apply fails.
- A service that exits right after start is reported as a successful change.
- Edited unit files are not reloaded.
- `enable=false` on an alias disables the real unit and removes the alias.
- Oneshot without `RemainAfterExit` changes every run.

## Phase 2: add

| Resource | Add now | Later | Skip |
|---|---|---|---|
| File | `validate`, `sensitive`, `replace=false` | `Link` resource, `FileLine`, URL source with checksum, templates, recursive removal, numeric owner | recursive copy/purge, auto parents, backups, symbolic modes |
| Exec | `timeout`, `returns`, `tries`/`delay`, `environment`, `name`, `sensitive` | `changed_when`, list-form command, `user`, `stdin` | `refreshonly`, `failed_when`, `script`, `raw`, `removes` |
| Package | `names`, `version`, `refresh`; test for `latest` | `purged`, `hold`, local `.deb`/`.rpm`, apt repository resource | groups, version ranges, system upgrade, raw install options |
| Service | `reload_if`, `restart_if`, automatic daemon-reload, verify after start | `masked`, `svc:restart()`/`reload()` | handlers/notify, `restarted` ensure values, init-script options |

```lua
File{
  path      = "/etc/sudoers.d/ops",
  content   = c,
  mode      = "0440",
  validate  = "visudo -cf %s",
  sensitive = true,
}
Exec{
  name        = "register",
  command     = 'register --token "$TOKEN"',
  environment = {
    TOKEN = t,
  },
  sensitive   = true,
  returns     = { 0, 3 },
  timeout     = 60,
  tries       = 5,
  delay       = 10,
}
Package{
  names   = { "nginx", "curl" },
  refresh = true,
}
Package{
  name    = "nginx",
  version = "1.26.*",
}
Service{
  name      = "nginx",
  ensure    = "running",
  reload_if = a.changed or b.changed,
}
```

## Decisions needed

| # | Question | Recommendation |
|---|---|---|
| 1 | Restart/reload: fields or methods? | `reload_if`/`restart_if` fields; methods later if needed |
| 2 | Default Exec timeout | 300 s, 0 disables |
| 3 | Exec environment | Fixed PATH, HOME, locale for both apply and agent |
| 4 | Package removing or replacing others | Fail; no override |
| 5 | Version pin may downgrade | Yes |
| 6 | Refresh package index by default | No, opt-in |
| 7 | `latest` on a held/excluded package | Fail, in check mode too |
| 8 | Lists: `names` or `name={...}` | `names` |
| 9 | Declaring symlinks | Separate `Link{path, target}` |
| 10 | File under a directory another user controls | Do not refuse yet; document |
| 11 | Check mode when an earlier step might fix it | "would change" |
| 12 | Service dies right after start | Fail, after about 1 s |
| 13 | Guard exits 126/127 | Fail on apply, "would change" in check |
| 14 | Line editing at all | Yes, later, `FileLine` only |

Known limit to document rather than solve: if a run fails after a config change, the next
run sees no change and will not reload.
