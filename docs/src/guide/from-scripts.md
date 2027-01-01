# Coming from scripts

If you set up servers with scripts in the shell or in Python, much of what they do has a resource in Caravel. What has none can stay a script.

## What is different

- **You describe the result.** A script says what to do, and has to find out first what is done already. In a manifest, you declare how things should be, and Caravel only changes what differs. So a second run changes nothing, apart from commands that you run with [`Exec`](resources.md#commands-with-exec) and no condition.
- **The first failure stops the run**, as with `set -e`. If a service still had to be reloaded, the next run does that, although the file is right by then.
- **Mistakes in the code are found before the first change**, and not when the script gets to that line. See [Linting and formatting](linting.md).
- **The language is Luau.** Lists count from 1, "not equal" is `~=`, a new variable needs `local`, and `0` and `""` count as true. There is no `io` library, and files of the project are read with [`caravel.read`](data.md). [The manifest language](language.md) has the rest.

## The same setup as a script and as a manifest

This script installs nginx, and reloads it if its configuration changed:

```sh
#!/bin/sh
set -e
dpkg -s nginx > /dev/null 2>&1 || apt-get install -y nginx
if ! cmp -s blog.conf /etc/nginx/conf.d/blog.conf; then
  install -m 0644 blog.conf /etc/nginx/conf.d/blog.conf
  systemctl reload nginx
fi
systemctl enable --now nginx
```

If the reload fails here, the next run finds the right file and does not reload again. The manifest does not have this problem:

```lua,ignore
caravel.core.Package{
  name = "nginx",
}
local conf = caravel.core.File{
  path   = "/etc/nginx/conf.d/blog.conf",
  source = "files/blog.conf",
  mode   = "0644",
}
caravel.core.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

It also works where the package manager is dnf, shows what it would do with `--check --diff`, and keeps the old version of the file.

## Commands and their equivalents

| In a script | In Caravel |
|---|---|
| `apt-get install`, `dnf install` | [`Package`](resources.md#packages) |
| `mkdir -p` | [`File`](resources.md#files) with `ensure = "directory"` |
| `cp`, `install`, `chown`, `chmod` | `File` with `source`, `owner`, `group` and `mode` |
| `cat > file <<EOF`, a template in Python | `File` with `content`, or with a [`template`](templates.md) |
| `grep -q ... \|\| echo ... >> file`, `sed -i` | [`FileLine`](../reference/fileline.md) |
| `systemctl enable --now` | [`Service`](resources.md#services-and-schedules) |
| `useradd`, `usermod` | [`User`](resources.md#users-and-ssh-keys) |
| `crontab -e` | [`Cron`](../reference/cron.md) or [`Timer`](../reference/timer.md) |
| `curl -o`, `tar -xzf` | `File` with an address as `source`, and [`Archive`](../reference/archive.md) |
| `git clone`, `git pull` | [`GitRepo`](../reference/gitrepo.md) |
| Any other command | [`Exec`](resources.md#commands-with-exec) |
| `. /etc/os-release`, `hostname` | [`facts`](facts.md) |
| `try` and `except`, or a `trap` on `ERR` | [`caravel.try`](failures.md). Its `always` does not run after Ctrl+C, unlike a `trap` on `EXIT` |
| `json.load`, `yaml.safe_load` | [`caravel.json.decode`, `caravel.yaml.decode`](data.md#json-yaml-and-toml) |
| `import`, `source lib.sh` | [`require`](projects.md) |
| `flock`, so that it runs only once at a time | Nothing. Caravel [waits for the other run](running-safely.md#two-runs-at-the-same-time) |
| A log of what was done | [`caravel reports`](running-safely.md#reports-of-earlier-runs) |
| A loop over hosts with `ssh` | [The agent](agent.md), which gets the code from git. To start a run on all hosts right away, use the loop, as in [Tutorial 5](tutorial-servers.md#step-9-ask-all-servers-with-one-command), or [commands on hosts](../server/commands.md) if you have a Caravel server |

## Run a script that you have

A script that works need not be rewritten. Keep it in `files/`, put it on the host with `File`, and run it with `Exec`. If it is in Python, the host needs that as well:

```lua,ignore
caravel.core.Package{
  name = "python3",
}
local script = caravel.core.File{
  path   = "/usr/local/sbin/sync-dns.py",
  source = "files/sync-dns.py",
  mode   = "0755",
}
caravel.core.Exec{
  command = script.path,
  unless  = `{script.path} --check`,
}
```

Without `unless`, it would run every time and count as a change every time. Here, the script has an option `--check` that succeeds if there is nothing to do. If your script has none, `creates` can name a file
that it makes, or you can leave such work to a [`Timer`](../reference/timer.md).

## Use the output of a script in a manifest

A script that finds out something about the host can be a [custom fact](facts.md#custom-facts). Put it in `/etc/caravel/facts.d`, make it executable, and have it print JSON or YAML:

```python
#!/usr/bin/env python3
import json
import os

print(json.dumps({"has_backup_disk": os.path.exists("/dev/sdb")}))
```

The manifest can then ask for it:

```lua
if facts.has_backup_disk then
  print("this host has a disk for backups")
end
```

Facts are gathered when a run begins, with `--check` as well. So the script must not change anything. If a manifest puts it on the host, with `File`, the fact is there from the next run on. Until then it is `nil`, and the same goes for a script in Python on a host that has no Python yet.

## Use the result of a run in a script

With `--output json`, Caravel prints the [report](../reference/report.md) of the run:

```python
import json
import subprocess

run = subprocess.run(
    ["caravel", "apply", "site.cvl", "--check", "--output", "json"],
    capture_output=True,
    text=True,
)
report = json.loads(run.stdout)
print(report["status"], report["error"] or "")
for resource in report["resources"]:
    if resource["status"] != "unchanged":
        print(resource["type"], resource["name"], resource["status"])
```

```text
would_change
File /etc/motd would_change
```

## Modules in Python

A [module](modules.md) is written in Luau or in Rust. There is no way to write one in Python, so what is in Python stays a script that an `Exec` runs.

## Tests

Caravel has nothing like `pytest` for a project, so you cannot write a test that a file gets a certain line on `web1`. [`caravel lint` and `caravel validate`](projects.md#checking-the-code) find mistakes in the code. To
see what it really does, apply it in a [container](installation.md#in-a-container-for-practice), and check the files there, for example with `grep` in a script.
