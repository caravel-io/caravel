# The web GUI

The web GUI is at `https://caravel.example.org:9141`. To sign in, you need an account. The first one is `admin`, which
`caravel-server init` makes. Others are made on the server:

```sh
sudo caravel-server admins add anne
```

It prints a link to choose a password, and the fingerprint of the certificate. [The first account](first-steps.md#the-first-account) shows
this step by step, and [Accounts](access.md#admins-and-viewers) has all about roles and forgotten passwords. People can also sign in with
[the accounts of your organization](oidc.md).

The browser warns about the certificate, because the server made it itself. Compare the SHA-256 fingerprint in the details of the
warning with the one that `init` or `admins add` printed, then accept it. The browser may ask again when the server makes a new
one, which it does once a year and when `names` in `server.toml` changes. To avoid the warning, [use your own
certificate](#a-certificate-that-browsers-trust).

`Docs` at the top right opens this documentation, for the version of the server.

The pages are listed in the menu on the left. The button at the top of it leaves only the icons, and the browser remembers that. On a narrow screen, the button opens the menu.

| Page | What is on it |
|---|---|
| Hosts | All hosts that joined, those that failed first, then those that are offline. The search finds hosts that have what you type in their name or system, in one piece: `web1` finds `web1`, `web12` and `wweb1`, and not `web21`. It takes [facts](viewing.md#see-your-hosts) too, such as `os.name == "Debian"`. "Actions" runs a command on all hosts in the list |
| A host | Its last 10 runs with what changed or failed, the last 10 commands that it was to run, and its facts |
| Changes | The last 50 runs of all hosts that changed something or failed |
| Requests | Hosts that ask to join, and those that were refused. Admins can approve and refuse them here |
| Commands | The [commands](#commands) that ran on hosts. Admins run them here |
| Modules | The [modules](modules.md) that the server keeps, with their versions and who published them. Nothing can be changed here |
| Logbook | The [audit log](access.md#who-did-what), for admins only. The search finds entries that have every word somewhere. The kinds beside it are commands, updates, enrollment, accounts, modules and the server itself. The text of commands is not searched, as it is only on the page of each command |

Your name at the top right leads to your account: your role, your sessions, a button that signs you out, and your [access tokens](access.md#access-tokens), which you can make and
remove there. The menu "Admin" beside it is only for admins. "Server info" shows the version, names, ports, fingerprint, disk space and limits of the server, and the access tokens of all accounts, and "Check for updates" looks for new
[versions](versions.md#upgrade-hosts) of the server and of Caravel.

A host is `offline` if it has no connection to the server now. One that lost it, such as during a restart, connects again by itself, mostly within seconds. After the server itself started, all hosts are
offline for a moment.

After 10 tries to sign in from one address in a minute, that address has to wait for up to a minute.

The web GUI does not change the code or the settings of hosts.

## Commands

Admins can run commands on hosts here, in the same way as with [`caravel-server command`](commands.md). **An admin is root on every host that takes commands.** No password is asked again.

1. On the page Commands, enter the command, which can have several lines, and the hosts, as in `web1`, `web*,db1` or `*`. The page of a host has a link that fills in the host.
2. "Review" shows the command and the name of every host that it would run on. Hosts that are offline are marked. Nothing is sent yet.
3. "Run on 14 hosts" sends it.

| Field | Meaning |
|---|---|
| May run for | How long the command may run, such as `30m` or `2h`, up to a day. It is stopped then |
| Waits for hosts that are offline for | How long they can still get it, such as `2d`, up to 7 days. It never runs there after that |
| Sensitive | For a command that holds a password. Read [Passwords](commands.md#passwords) first |

The command goes to exactly the hosts that were shown. A host that joined in the meantime does not get it, even if its name fits the pattern. If one of the hosts was removed, or its name belongs to another host by
then, nothing is sent to any of them, and the page is shown again with the hosts as they are now. Clicking the button twice, reloading the page or going back does not run the command a second time.

Characters in the command that cannot be seen, or that look like a space and are none, are written out, such as `\u{a0}`. They are often in text that was copied from a website, and make a command fail.

The page of the command shows how it stands on each host, with the end of the output below. The states are those of the [command line](commands.md#how-it-went). The page loads itself again every 2 seconds, or every 30 seconds while the command only waits for
hosts that are offline, and stops when all hosts are done. It shows 50 hosts at a time. The number of hosts in each state is a link that shows only those. If there is more output than fits, a link leads to all of it. "Cancel it" keeps the command from starting where it
waits, and stops it where it runs.

Commands that came from the command line or with an access token are listed too, and admins can cancel them here. The name of an account of the web GUI has `web account` in front of it, here and in the journal of the hosts.

A viewer sees when a command ran, who sent it, on which hosts, and how it ended. The command itself, its output and what the host said about it are only for admins, as each can hold a password. The Logbook shows who ran a command, when and on which hosts, with a link to its page.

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

A page that is left open does not go on showing what is on it. When the time without use is up, the browser goes to a page that says that you were signed out. If the session
goes on, as you work in another tab or window, it says so, and has a link back. Only a page with a form that you may have begun to fill in stays as it is as long as the session
goes on when that time is up. If it ends later, what is on that page can still be read, but the form does nothing any more. This needs no JavaScript, but a browser can be set up to ignore it. The
session itself ends in any case.

For [people from a provider](oidc.md#how-long-a-session-lasts), the server also asks the provider regularly whether they may still sign in.

## A certificate that browsers trust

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

## Use another port, or no web GUI

`port` in `[web]` sets another port. The service has no right to use one below 1024, so for 443, put a web server such as
nginx in front, which passes requests on to `https://localhost:9141` with the `Host` header that the browser sent. All
requests then come from one address for `caravel-server`, so everyone shares the limit of 10 tries in a minute.

To turn it off:

```toml
[web]
enabled = false
```
