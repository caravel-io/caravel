# Running as an agent

`caravel apply` runs once, when you ask it to. The agent runs on each host and applies its manifest
every 30 minutes, so that new code reaches the host by itself, and changes made by hand are put
right. [Tutorial 4](tutorial-agent.md) sets one up on a practice machine, step by step.

## Set up the agent

```sh
sudo caravel agent install
```

This writes a systemd unit, `/etc/systemd/system/caravel-agent.service`, and enables and starts it. The agent does a run as soon as it starts, also after
the machine has started, and the next one 30 minutes after that run has ended. As the service runs as root, `install`
refuses a `caravel` that another user could change or replace, such as one in a home folder: move it to
`/usr/local/bin`. It also creates the file
with the [settings of this machine](../reference/config-toml.md), `/etc/caravel/config.toml`. Set
the manifest to apply in it:

```sh
sudo caravel config set manifest /opt/my-config/manifests/role/web.cvl
```

Then do one run now, to see that it works:

```sh
sudo caravel agent once
```

If your code has [secrets](secrets.md#set-up-secrets), the host also needs its key, `/etc/caravel/key.txt`.

The agent reads its settings again before every run, and notices a new
`interval` at once, so you need not restart it. A mistake in them stops the runs, not the agent. `caravel agent
status`, the report and the server then show what is wrong.

The agent runs as root and does what the manifest says. So it refuses a manifest that every user can write, or that
is in a folder where every user can put another in its place, and also such code, data and files that the manifest uses. It does not refuse what belongs to one other user, or what a group can change, so make sure that only root can write there. `/tmp` is allowed, as only the owner of a file can replace
it there. The same is true for `config.toml` itself, as it says which manifest to apply.

[Settings of a machine](settings.md) has all that can be set, and the ways to do it.

## Get the code from git

With a `[source]`, the agent downloads the newest commit of a branch before each run. Push to the
branch, and every host follows. The host needs `git` for this. `manifest` is then a path in the repository:

```toml
manifest = "manifests/role/web.cvl"
interval = "30m"

[source]
git = "https://github.com/example/my-config"
branch = "main"
```

[Tutorial 5](tutorial-servers.md) sets this up with a git server and two hosts, each with a key of its own.

The only line that differs between hosts is `manifest`, which names the host's
[role](roles.md).

For a private repository, the agent uses root's SSH keys and git settings. Try it with
`sudo git ls-remote <address>`, which also lets you accept the server's host key.

Do not put a password or token in the address: every user can read `config.toml`, and sees the address
in the list of processes while git runs. Use an SSH key, or one of git's credential helpers.

What the agent does if it does not get the newest code depends on the reason:

| Reason | What is applied | The run |
|---|---|---|
| Git cannot be reached: the server is down, its name is not found, or it does not answer | The code that was downloaded last | Succeeds, and `caravel agent status` says that there may be newer code |
| Git refuses: it does not accept the key, there is no such repository, or this host does not trust the host key or certificate of the server | The code that was downloaded last | Fails, and the report, `caravel agent status` and the server say why |
| The branch does not exist, or was deleted | Nothing | Fails |

If nothing was downloaded yet, the run fails in each case. So does a run with `--branch`, as described below, as only the code of the
branch in the settings is kept.

A run that failed because git refuses can still have changed something. The status shows both:

```text
source: ssh://git@git.example.org/my-config.git, main (3f1c2ab); git did not give the code, so there may be newer code
last run: 11:42 UTC, 1 changed, 39 unchanged, failed: git ls-remote failed: git@git.example.org: Permission denied (publickey).
```

Caravel can only tell these cases apart by the message of git. A message that it does not know counts as a server that cannot be
reached. A repository in a folder that is not mounted looks like one that does not exist, so the run fails.

Whoever can push to that branch is root on your hosts. Protect it, and require reviews.

## Try a git branch on one host

Do new work on a branch, and try it on one host before it reaches the others. First look at what it
would change there, and then apply it:

```sh
sudo caravel agent once --check --diff --branch new-page
sudo caravel agent once --branch new-page
```

```text
using branch new-page (3f1c2ab) for this run only; the settings stay on main
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /var/www/index.html (content)
18 resources: 17 unchanged, 1 changed in 2.1 s
```

The settings do not change, so the next run of the agent puts back what is in its own branch. It does not
remove what only the other branch has, such as a new file. For a longer trial, run `caravel config set source.branch new-page`. The agent uses it from the next run
on, without a restart, and follows each commit to that branch. Set it back before you delete the branch.

To keep what a single run did for a while, [pause](#pause-the-agent) the agent after it.

`--check` is only for looking. It also works while the agent is paused, and `caravel agent status` goes on
showing the last real run. Without `--branch`, it checks the code that the agent would apply now.

## Status and logs of the agent

```sh
caravel agent status
```

```text
running since 09:12 UTC, version 0.9.0
manifest: manifests/role/web.cvl
source: https://github.com/example/my-config, main (3f1c2ab)
last run: 11:42 UTC, 2 changed, 38 unchanged
next run: 12:12 UTC, then 30 min after each run
```

`source` is the repository, the branch, and the commit that the last run applied. It is not there if
the manifest is a file on this machine. If the last run used [another branch](#try-a-git-branch-on-one-host), that is in
its own line: `last run: 11:42 UTC, branch new-page (71d2fe3), 1 changed, 17 unchanged`. `--output json` prints the same for a program.

`journalctl -u caravel-agent` shows what each run of the service printed, but not those that you started with `caravel agent once`, and `/var/lib/caravel/report.json` is the
[report](../reference/report.md) of the last one. An agent without a manifest writes a report too,
with the facts of the machine. `sudo caravel reports` lists [earlier runs](running-safely.md#reports-of-earlier-runs), each with the git
commit that it applied, and shows what one of them did.

Manifests can read what the agent is set to apply, as `facts.caravel.manifest`.

With a [server](../server/introduction.md), you see the runs of all hosts in one place. The status then has a line for it,
such as `server: caravel.example.org, connected, as web1`. If the server is down, the host goes on applying its manifest, and sends the reports later.

### When a run of the agent fails

A run of the agent [stops at the first failure](running-safely.md#a-failure-stops-the-run), like any other. The
agent goes on, and tries again at its next turn. The status then has the number of failures:

```text
last run: 11:42 UTC, 0 changed, 12 unchanged, 1 failed
```

`1 failed (handled)` is a failure that the manifest [dealt with](failures.md#continue-after-a-failure-with-go_on), so the run went on to its end.

If the run could not begin, the reason is there too, as in
`last run: 11:42 UTC, failed: there is no /opt/my-config/init.cvl`.

For a resource that failed, the status has no reason. `sudo caravel reports` lists the last runs with their IDs, and `sudo caravel reports <id>` shows the error of one of them:

```text
run       b811494f-2bd1-4d5d-8b75-89409815b74b
started   2027-01-02 11:42 UTC
...
failed: Service nginx at manifests/profile/web.cvl:34: systemctl reload -- nginx.service failed ...
```

Caravel sends no messages to anyone about this. For your monitoring, `last_run.status` in the output of
`caravel agent status --output json` is `failed` if the last run failed, and `last_run.finished_at` says when that
was.

## Pause the agent

To try something by hand without the agent putting it back, pause it. It then only reports what
it would change:

```sh
sudo caravel agent pause --for 2h "testing a new nginx configuration"
sudo caravel agent resume
```

Without `--for`, it stays paused until you resume it, also after a reboot. The reason is in the
status, for your colleagues. `caravel apply` still works as always. A run that is going on when you
pause the agent is not stopped.

## Stop or remove the agent

```sh
sudo systemctl stop caravel-agent             # until the next boot
sudo systemctl disable --now caravel-agent    # for good
```

A run that is going on ends [in an orderly way](running-safely.md#stopping-a-run), so this can take a
while if a package is being installed.

If you run `caravel apply` by hand during a run of the agent, it
[waits for it](running-safely.md#two-runs-at-the-same-time). The other way round, the agent skips its turn.

To remove it altogether, see [Uninstall Caravel](installation.md#uninstall-caravel) on the page about installation.

## Schedule and processes of the agent

```text
 systemd
   |
   +-- caravel agent run          keeps time, and does nothing else
         |
         +-- caravel agent once      one run; ends after it
         |
         +-- caravel agent connect   the connection to a Caravel server, if there is one
```

A run that crashes does not take the agent along, and a slow network does not hold up a run.

The first run begins when the agent starts. The next one is due 30 minutes after that run has **ended**, or after your `interval`, so two runs never overlap. A new `interval` counts within seconds.

## Files of the agent

Everything that it remembers is in `/var/lib/caravel`, so a restart loses nothing:

| File | What is in it |
|---|---|
| `report.json` | The report of the last run |
| `project/` | The code from git |
| `state/last-run.json` | The short version of the report, for `caravel agent status` |
| `state/agent.json` | The process, its version, and when the next run is due |
| `state/run.lock` | Who is running now |
| `state/owed.json`, `state/unsettled.json` | What [a run that stopped halfway](code-runs-twice.md#an-on_change-that-did-not-run) still has to do |
| `state/reports/`, `state/history/` | Earlier reports, and old versions of files |
| `outbox/` | Reports that the server did not get yet |

`caravel agent status` only reads these files, so it also works when the agent does not run.

## Files that the agent refuses

The agent runs as root and does what the code says, so whoever can change the code, the settings or the program is root on this host. It therefore refuses:

- a `caravel` that another user could replace, when you install the agent
- a `config.toml` that another user can change
- a manifest, and files that it uses, that every user can change, or that are in a folder where every user can replace them

## The agent after an upgrade

If the host has joined a [Caravel server](../server/introduction.md), this gets the newest version from it and installs it:

```sh
sudo caravel agent upgrade
```

An admin of the server can [do the same for many hosts](../server/versions.md#upgrade-hosts). You can also
install the package of another version yourself.

You need not restart the agent. After each run it looks whether the program was replaced, and if so, it
starts the new version. Until then, `caravel agent status` shows the old one.

## The agent without systemd

`caravel agent run` is the agent itself. Have something else start it, or start
`caravel agent once` on a schedule of your own.
