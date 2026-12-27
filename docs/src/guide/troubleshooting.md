# When something goes wrong

Caravel stops at the first failure and says which file and line caused it:

```text
failed: File /tmp/no/hello at site.cvl:3: parent directory /tmp/no does not exist
1 resource: 0 changed, 1 failed
```

Read the line starting with `failed:`. If the resource is part of a [module](modules.md), the
line after it says which declaration in your own code led there. Fix the cause and apply again:
steps that already succeeded are left alone.

## Before you ask anyone

```sh
cd my-config
caravel validate                     # spelling, syntax and parameters
caravel apply . --check --diff       # what would change
caravel apply . --check --verbose    # every resource, and where it is declared
caravel facts                        # what Caravel knows about this host
```

You can also put `print(...)` anywhere in a manifest to see a value.

## Common messages

| Message | What to do |
|---|---|
| ``unknown field `contnet` `` | A parameter is misspelled. The message lists the ones that exist. |
| `undefined variable 'present'` | Usually missing quotes: write `ensure = "present"`. Otherwise a misspelled name, or a missing `local`. |
| `File has no 'chagned'` | A handle has no property of that name. See the resource's reference page. |
| `there is no module 'apche'` | The name is misspelled, or the module is not in `[dependencies]` in `Caravel.toml`. |
| `motd is v2.0.0 in Caravel.toml but v1.0.0 in Caravel.lock` | Run `caravel module update motd`, and commit `Caravel.lock`. The same goes for a module that is not in `Caravel.lock`. |
| `there is no init.cvl in ...` | A project need not have one. Name the manifest to apply, as in `caravel apply hosts/web1.cvl`. |
| `Caravel.toml decides which code runs, but belongs to another user` | It is in a folder above your manifest, and anyone could leave one in a shared folder such as `/tmp`. If it is yours, change its owner with `chown`. If not, remove it. |
| `git fetch failed`, `git ls-remote failed` | A module could not be downloaded. Try `git clone` with the same address, as the same user: Caravel uses that user's keys, but cannot ask for a password. |
| `parent directory ... does not exist` | Declare the directory first, with `ensure = "directory"`. |
| `... is already declared at ...` | Each resource may be declared once per run. Merge the two. |
| `... exists and is not from Caravel` | A `Cron` or `Sysctl` would replace a file that something else made. Choose another name, or remove the file. |
| `no package named ...` | Check the spelling, and set `refresh = true` in case the package list is old. Names differ between distributions. |
| `... is a virtual package provided by ...` | Use one of the package names it lists. |
| `service "..." is not found` | Declare the package that provides it first, and check the name with `systemctl list-unit-files`. |
| `did not stay running` | The service started, then stopped. Its last log lines follow the message; often its configuration is wrong. |
| `... cannot be reloaded; use restart` | The service has no reload. Use `on_change = web.restart`. |
| ``invalid type: integer `644`, expected a string`` | Write `mode` in quotes: `"0644"`. |
| `your key cannot open ...` | This machine or person may not read that secret. See [Data and secrets](secrets.md#changing-who-can-read). |
| `manifests must end in .cvl` | Rename the file. |
| `waiting: ... is being applied` | Another run is going on, by someone else or by the agent. Yours starts after it. Ctrl+C cancels yours. |
| `another run is waiting; try again later` | Only one run may wait. |
| `Permission denied` | Run it as root, with `sudo`. |

## Warnings about facts

A warning means that a fact could not be read, or that a file with
[custom facts](facts.md#custom-facts) was skipped:

```text
warning: /etc/caravel/facts.d/role.yaml: skipped, /etc/caravel/facts.d/role.yaml is writable by other users
```

`chmod 644` fixes this one. The run goes on, and stops only if your code uses a built-in
section that is missing. A custom fact that was skipped reads as `nil`, so do not ignore the
warning. To see only what is wrong with one fact, ask for it, as in `caravel facts role`.

## It changes something on every run

- An `Exec` without a guard always runs: add `creates`, `unless` or `onlyif`.
- Something else may be changing the file back, such as another tool or the program that
  owns it. `--check --diff` shows what differs.

## The configuration changed but the service did not notice

Caravel remembers a reload that a failed run did not get to, and does it in the next run, but only
one from `on_change`. If you use `reload_if` or `if conf.changed`, use `on_change` instead, or reload
the service by hand:

```sh
sudo systemctl reload nginx
```

## The agent does nothing

`caravel agent status` says why: it is not running, has no manifest, is paused, or its settings hold
a mistake. If a run could not begin, it says why. For one that failed later, see
`journalctl -u caravel-agent`.
