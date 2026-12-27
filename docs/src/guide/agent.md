# Running as an agent

`caravel apply` runs once, when you ask it to. The agent runs on each host and applies its manifest
every 30 minutes, so that new code reaches the host by itself, and changes made by hand are put
right. [Tutorial 4](tutorial-agent.md) sets one up on a practice machine, step by step.

## Set it up

```sh
sudo caravel agent install
```

This makes a systemd service, `caravel-agent.service`, and starts it. It also creates the file
with the [settings of this machine](../reference/config-toml.md), `/etc/caravel/config.toml`. Set
the manifest to apply in it:

```toml
manifest = "/opt/my-config/manifests/role/web.cvl"
```

Then do one run now, to see that it works:

```sh
sudo caravel agent once
```

That is all. The agent reads its settings again before every run, and notices a new
`interval` at once, so you need not restart it. A mistake in them stops the runs, not the agent.

## Get the code from git

With a `[source]`, the agent downloads the newest commit of a branch before each run. Push to the
branch, and every host follows. `manifest` is then a path in the repository:

```toml
manifest = "manifests/role/web.cvl"
interval = "30m"
splay = "5m"

[source]
git = "https://github.com/example/my-config"
branch = "main"
```

The only line that differs between hosts is `manifest`, which names the host's
[role](roles.md). With many hosts, set `splay` too: each agent then waits for a random time when it
starts, so that they do not all ask for the code at once.

For a private repository, the agent uses root's SSH keys and git settings. Try it with
`sudo git ls-remote <address>`, which also lets you accept the server's host key.

If git cannot be reached, the agent applies the code it downloaded last, and
`caravel agent status` says so.

Whoever can push to that branch is root on your hosts. Protect it, and require reviews.

## See what it does

```sh
caravel agent status
```

```text
running since 09:12, version 0.3.0
manifest: manifests/role/web.cvl
source: https://github.com/example/my-config, main (3f1c2ab)
last run: 11:42, 2 changed, 38 unchanged
next run: 12:12, then every 30 min
```

`source` is the repository, the branch, and the commit that the last run applied. It is not there if
the manifest is a file on this machine. `--output json` prints the same for a program.

`journalctl -u caravel-agent` shows what each run printed, and `/var/lib/caravel/report.json` is the
[report](../reference/report.md) of the last one. An agent without a manifest writes a report too,
with the facts of the machine.

Manifests can read what the agent is set to apply, as `facts.caravel.manifest`.

## Pause it

To try something by hand without the agent putting it back, pause it. It then only reports what
it would change:

```sh
sudo caravel agent pause --for 2h "testing a new nginx configuration"
sudo caravel agent resume
```

Without `--for`, it stays paused until you resume it, also after a reboot. The reason is in the
status, for your colleagues. `caravel apply` still works as always. A run that is going on when you
pause the agent is not stopped.

## Stop it

```sh
sudo systemctl stop caravel-agent             # until the next boot
sudo systemctl disable --now caravel-agent    # for good
```

A run that is going on ends [in an orderly way](running-safely.md#stopping-a-run), so this can take a
while if a package is being installed.

If you run `caravel apply` by hand during a run of the agent, it
[waits for it](running-safely.md#two-runs-at-once). The other way round, the agent skips its turn.

## Without systemd

`caravel agent run` is the agent itself. Have something else start it, or start
`caravel agent once` on a schedule of your own.
