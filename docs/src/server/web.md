# The web GUI

The web GUI is at `https://caravel.example.org:9141`. To sign in, you need an account. The first one is `admin`, which
`caravel-server init` makes. Others are made on the server:

```sh
sudo caravel-server admins add blackbeard
```

It prints a link to choose a password, and the fingerprint of the certificate. [The first account](first-steps.md#the-first-account) shows
this step by step, and [Accounts](access.md#admins-and-viewers) has all about roles and forgotten passwords. People can also sign in with
[the accounts of your organization](oidc.md).

The browser warns about the certificate, because the server made it itself. Compare the SHA-256 fingerprint in the details of the
warning with the one that `init` or `admins add` printed, then accept it. The browser may ask again when the server makes a new
one, which it does once a year and when `names` in `server.toml` changes. To avoid the warning, [use your own
certificate](#certificate-of-the-web-gui).

`Docs` at the top right opens this documentation, for the version of the server.

The pages are listed in the menu on the left. The button at the bottom of it leaves only the icons, and the browser remembers that. On a narrow screen, the button opens the menu.

| Page | What is on it |
|---|---|
| [Hosts](#hosts) | All hosts that joined, and a search |
| [Changes](#changes) | The last runs that changed something or failed, of all hosts |
| [Requests](#requests) | Hosts that ask to join |
| [Commands](#commands) | Commands on hosts, and how they went |
| [Modules](#modules) | The modules that the server keeps |
| [Logbook](#logbook) | Who did what. Only for admins |
| [Your account](#your-account), by your name at the top right | Your sessions and access tokens |
| [The menu "Admin"](#the-menu-admin), beside your name | The server itself, and new versions. Only for admins |

What a [viewer](access.md#admins-and-viewers) may not do is not shown to them. The web GUI does not change the code or the settings of hosts.

After 10 tries to sign in from one address in a minute, that address has to wait for up to a minute.

## Hosts

This is the first page. Hosts that failed come first, then those that are offline.

| State | Meaning |
|---|---|
| `ok` | The last run went well |
| `failed` | The last run failed, whether the host is online or not |
| `offline` | The host has no connection to the server now. One that lost it, such as during a restart, connects again by itself, mostly within seconds. After the server itself started, all hosts are offline for a moment |
| `no report yet` | The host joined, and did not send a report yet |

The numbers above the list, such as "3 failed", show only those hosts.

### Search for hosts

Type a part of the name of a host, or of its system. The list changes as you type. The text has to be there in one piece, and upper and lower case are the same: `web1` finds `web1`, `web12` and
`wweb1`, and not `web21`. What fits best comes first.

To search by [facts](../guide/facts.md), write an expression:

| Expression | Hosts that it finds |
|---|---|
| `os.id == "debian"` | With Debian |
| `os.family == "redhat" && os.version_major == "9"` | With version 9 of RHEL, Rocky or Alma |
| `cpu.logical_cores >= 8 \|\| memory.total_bytes > 32000000000` | With many cores or much memory |
| `os.pretty_name.contains("trixie")` | With this text in a fact. There are `startsWith`, `endsWith` and `matches` too, and the last one takes a regular expression |
| `network.domain in ["example.org", "example.com"]` | In one of these domains |
| `caravel.version != "0.9.0"` | With another version of Caravel |
| `!(os.id == "debian")` | With anything but Debian |
| `"/srv" in mounts` | With something mounted at `/srv` |
| `has(caravel.manifest) && caravel.manifest.endsWith("role/web.cvl")` | Whose agent applies this manifest |
| `pp_role == "database"` | With this [custom fact](../guide/facts.md#custom-facts) |

Text is in quotes, and numbers are not. The language is [CEL](https://cel.dev), without what makes new lists or texts, such as `map` and `filter`. To look through a list or a table, use `exists` or `all`.

You do not have to know the facts by heart. Type `?`, or press the down arrow in the empty field, to see all of them with their most common values, and `?memory` for those with that in their name. While you write an
expression, the facts and values that fit are suggested. The arrow keys choose one, and Tab or Enter takes it.

A host that does not have a fact is never found by it, also not with `!=`: `pp_role != "database"` leaves out the hosts without any `pp_role`. A host that did not send a report yet has no facts at all.

While an expression is not complete, the list stays as it was, and a line above it says what is wrong. If no host has the fact that you wrote, the line says that too. The address of the page has the
search in it, so you can save it as a bookmark or send it to somebody.

### Act on all hosts in the list

"Actions" has "Run a command on 14 hosts". It opens the page [Commands](#commands) with exactly the hosts that are in the list, and shows them once more before anything is sent. If the list has all hosts, the field
says `*`. While you are still writing an expression, the button cannot be clicked, as the list is not what you searched for yet.

### Upgrade a host

A host with an older version of Caravel than the newest one that the server has gets the button "Upgrade to 0.9.1", here and on its own page. It upgrades that host at once. While it is going on, `upgrading` leads to the command, and if
it failed, `upgrade failed` leads to the reason. [Upgrading hosts](versions.md#upgrade-hosts) describes what happens on the host, and how to upgrade many at a time.

### Add a host

Below the list, "Add a host" has the command to run on a new host. The server needs a version of Caravel for that: "Check for updates" in the menu "Admin" gets one.
[Installing Caravel on a host](versions.md#install-caravel-on-a-host) has the details.

### The page of a host

Click its name. Its page has:

- when it was last seen and joined, its fingerprint and its ID
- its last 10 runs, with what changed or failed in each
- the last 10 commands that it was to run
- all its facts
- "Run a command", which opens the page Commands with this host

To remove a host, use [`caravel-server hosts remove`](hosts.md#remove-or-replace-a-host) on the server.

## Changes

The last 50 runs of all hosts that changed something or failed, the newest first. Runs without changes are only on the page of each host.

## Requests

Hosts that ask to join, and those that were refused. Admins approve and refuse them here. Compare the fingerprint with the one that the host shows before you approve it: see
[Adding and removing hosts](hosts.md), under [Let a host join without the key](hosts.md#let-a-host-join-without-the-key).

## Commands

Admins can run commands on hosts here, in the same way as with [`caravel-server command`](commands.md). **An admin is root on every host that takes commands.** No password is asked again.

1. Enter the command, which can have several lines, and the hosts, as in `web1`, `web*,db1` or `*`. "Actions" on the page Hosts and "Run a command" on the page of a host fill in the hosts.
2. "Review" shows the command and the name of every host that it would run on. Hosts that are offline are marked. Nothing is sent yet.
3. "Run on 14 hosts" sends it.

These are under "Options":

| Field | Meaning |
|---|---|
| May run for | How long the command may run, such as `30m` or `2h`, up to a day. It is stopped then |
| Waits for offline hosts for | How long they can still get it, such as `2d`, up to 7 days. It never runs there after that |
| Sensitive | For a command that holds a password. Read [Passwords in commands](commands.md#passwords-in-commands) first |

The command goes to exactly the hosts that were shown. A host that joined in the meantime does not get it, even if its name fits the pattern. If one of the hosts was removed, or its name belongs to another host by
then, nothing is sent to any of them, and the page is shown again with the hosts as they are now. Clicking the button twice, reloading the page or going back does not run the command a second time.

Characters in the command that cannot be seen, or that look like a space and are none, are written out, such as `\u{a0}`. They are often in text that was copied from a website, and make a command fail.

The page of the command shows how it stands on each host, with the end of the output below. The states are those of the [command line](commands.md#results-and-exit-status). The page loads itself again every 2 seconds, or every 30 seconds while the command only waits for
hosts that are offline, and stops when all hosts are done. It shows 50 hosts at a time. The number of hosts in each state is a link that shows only those. If there is more output than fits, a link leads to all of it. "Cancel it" keeps the command from starting where it
waits, and stops it where it runs.

Commands that came from the command line or with an access token are listed too, and admins can cancel them here. The name of an account of the web GUI has `web account` in front of it, here and in the journal of the hosts.

A viewer sees when a command ran, who sent it, on which hosts, and how it ended. The command itself, its output and what the host said about it are only for admins, as each can hold a password. The Logbook shows who ran a command, when and on which hosts, with a link to its page.

## Modules

The [modules](modules.md) that the server keeps, with their versions, who published them, and the SHA-256 of each file. Nothing can be changed here: see
[Keeping modules on the server](modules.md).

## Logbook

The [audit log](access.md#the-audit-log), for admins only. The search finds entries that have every word somewhere. The kinds beside it are commands, updates, enrollment, accounts, modules and the server itself. The text
of commands is not searched, as it is only on the page of each command.

## Your account

Your name at the top right leads to your role and these:

- **Sessions**: where you are signed in, and when each was last used. A button signs out all others.
- **Access tokens**: what [`caravel validate`](validate.md), [`caravel command`](commands.md#run-commands-from-your-own-computer) and [`caravel module publish`](../guide/deploying-modules.md#publish-to-a-caravel-server) need
  on your own computer. "New token" asks for a name, how long it works, and what it may do, on which hosts or for which modules. The token is shown once. [Access tokens](access.md#access-tokens) has all about them.
- "Sign out".

## The menu "Admin"

**Server info** shows the version of the server, its names, ports and fingerprint, the disk space that it uses and has left, how long it keeps runs, and the access tokens of all accounts.

**Check for updates** asks GitHub for the newest version. Nothing else makes the server ask there. It gets the packages for hosts at once, so that the hosts with an older version get [their button](#upgrade-a-host). If
there is a newer version of the server itself, a button upgrades it: see the [Installing and upgrading Caravel on hosts](versions.md) page, under [Upgrade the server](versions.md#upgrade-the-server). In a container, the page shows what to change in `compose.yaml`.

## How long a session lasts

Everyone has to sign in again after 12 hours, and after an hour without use. Both can be set in `/etc/caravel/server.toml`:

```toml
[web]
session = "8h"
idle = "30m"
```

| Key | What it is | Allowed | Default |
|---|---|---|---|
| `session` | The longest that a session can last, however much it is used | `5m` to `30d` | `12h` |
| `idle` | How long it lasts without use | `5m` to as long as `session` | `1h` |

Opening a page or sending a form counts as use. Looking at a page does not, however long. A new value also counts for those who are signed in already, once the server was
restarted.

A page that is left open does not go on showing what is on it. When the time without use is up, the browser goes to a page that says that you were signed out. If the session goes on, as you work in another tab or
window, it says so, and has a link back. The list of hosts, the Logbook and pages with a form that you may have begun to fill in stay as long as the session goes on, and go away when it has ended. If JavaScript
is turned off, one of these can stay in sight after that, but nothing on it works any more. The session itself ends in any case.

For [people from a provider](oidc.md#how-long-a-session-lasts), the server also asks the provider regularly whether they may still sign in.

## Certificate of the web GUI

To get one and renew it without doing anything, for example from Let's Encrypt, see [Certificates with ACME](acme.md). If you have the files of a
certificate, set them in `/etc/caravel/server.toml`:

```toml
[web]
cert = "/etc/caravel/web.pem"
key = "/etc/caravel/web.key"
```

`cert` is the certificate, followed by any others between it and the root. The server does not run as root, so its user
must be able to read the key:

```sh
sudo chown root:caravel-server /etc/caravel/web.key
sudo chmod 640 /etc/caravel/web.key
sudo systemctl restart caravel-server
```

The server reads both files again every hour, so a tool that renews them does not have to restart it. If it cannot read
them then, it goes on with the old ones and its log says why. Hosts do not use this certificate.

## Change the port, or turn the web GUI off

`port` in `[web]` sets another port. The service has no right to use one below 1024, so for 443, put a web server such as
nginx in front, which passes requests on to `https://localhost:9141` with the `Host` header that the browser sent. All
requests then come from one address for `caravel-server`, so everyone shares the limit of 10 tries in a minute.

To turn it off:

```toml
[web]
enabled = false
```
