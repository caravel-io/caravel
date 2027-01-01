# Hosts, reports and packages

## List hosts

```sh
sudo caravel-server hosts
```

```text
NAME  STATE    LAST RUN                        SYSTEM               CARAVEL  LAST SEEN
web1  managed  11:42, 2 changed, 38 unchanged  Debian GNU/Linux 13  0.9.0    online
web2  managed  11:40, nothing to apply         Debian GNU/Linux 13  0.9.0    3 min ago
```

`online` means that the host is connected at this moment. A host that was turned off without shutting down is noticed after about a minute. Otherwise, `LAST SEEN` says when the
server last heard from it. A `-` means that the server has no report of the host
yet: if the agent was there before the host joined, the first one comes with its next run. To find hosts by their facts,
such as all with Debian, use the [search of the web GUI](web.md#search-for-hosts). One host in detail, with its last runs and what
changed or failed in them:

```sh
sudo caravel-server hosts show web1
```

Both take `--output json`, for scripts. There, `online` is `true` or `false`, or `null` if the server does not run, as nobody knows then. For one host, that also has all its [facts](../guide/facts.md).

## List installed packages

Each host sends the list of its installed packages with every report. To see which hosts have a package, and in which
version:

```sh
sudo caravel-server packages openssl
```

```text
HOST  PACKAGE  VERSION          ARCH
web1  openssl  3.5.1-1+deb13u1  amd64
web2  openssl  3.5.0-2          amd64
```

`--hosts` limits this to some hosts. Without the name of a package, it lists all that they have:

| Command | What it lists |
|---|---|
| `caravel-server packages openssl` | `openssl` on all hosts |
| `caravel-server packages openssl --hosts web1,db1` | `openssl` on these two hosts |
| `caravel-server packages 'openssl*' --hosts 'web*'` | Packages that begin with `openssl`, on hosts that begin with `web` |
| `caravel-server packages --hosts web1` | Every package on `web1` |

`*` stands for any text. Put such a name in quotes, so that the shell leaves it alone. `--output json` is for scripts.

If a host has sent no list, a line says so: `no list of packages from web3`. It may have the package or not.

The list is as of the last report. It has what dpkg or rpm knows, so not a program that someone copied to `/usr/local`, or
installed with `pip`. What you install between two runs is there after the next one. If a host could not list its packages, its
run prints a warning, and the server keeps the list that it has.

To not send the list, set this on the host. With the next report, the server deletes what it has:

```sh
sudo caravel config set server.package_info false
```

## States of a host

`STATE` in the list of hosts is one of these:

| State | Meaning |
|---|---|
| `managed` | It has joined, and the server takes reports from it |
| `waiting` | It asked to join, and an admin has to approve it |
| `waiting, name is taken` | The same, and approving it replaces the host that has this name now |
| `refused` | An admin refused it. You can still approve it |

If a host waits under the name of one that has joined, both are in the list. After you approve the new one, `SYSTEM` and
`CARAVEL` are empty until its next report. A host that waits or was refused is forgotten when it has not asked for 7 days.

On the host, `caravel agent status` has a line about the server:

```text
server: caravel.example.org, connected, as web1
```

It says one of these, and how many reports wait to be sent, if any:

| Status | Meaning |
|---|---|
| `connected, as web1` | The server and the host are connected all the time |
| `joined, as web1` | The host has joined, but its agent is not running, so nothing is connected. |
| `connected for reports only, as web1: ...` | Reports arrive, but no connection stays open, so the server does not show the host as `online`. The reason follows. See [Connection problems of hosts](troubleshooting.md) |
| `waiting for approval, as web1, fingerprint ...` | Approve it on the server. The host asks every 15 seconds |
| `refused to let this host join, as web1` | An admin refused it. The host still asks every 5 minutes |
| `unreachable since ...` | The last contact failed, and the reason follows. The host tries again after a few seconds, then less and less often, up to every 5 minutes |
| `removed this host, web1` | The server no longer knows it. Let it join again |
| `not joined` | `[server]` is in the settings, but the host never joined |

`caravel agent status --output json` has the same for scripts, with `online` for the open connection.

## Data that hosts send

The [report](../reference/report.md) of each run: of the agent, and of `sudo caravel apply` by hand, also
with `--check`. It holds the facts, and the resources that changed or failed. The rest is only counted. The list of
[installed packages](#list-installed-packages) comes with it, unless you turn that off.
File contents are never in a report. Error messages, commands and custom facts are, so keep secrets out of
those.

If the server cannot be reached, reports wait on the host. It keeps the newest 100, which is two days of runs,
and sends them later. A run never waits for the server.

A run of any other user than root is not sent.

The server keeps runs without changes for 30 days, and runs that changed something or failed for a year. Runs with
`--check` that would change something count as runs without changes. Change both times in
[`server.toml`](../reference/server-toml.md), above the first line in square brackets, and restart the server:

```toml
keep_unchanged = "7d"
keep_changes = "90d"
```

```sh
sudo systemctl restart caravel-server
```

It also keeps at most 64 MB of runs for one host, and removes the oldest ones first. If the details of one run are
larger than 1 MB, it keeps only the counts. It refuses a report whose facts are larger than 1 MB, or that is
larger than 16 MB in all, and its log says so. That can only happen with very large custom facts or manifests.
