# Caravel server

`caravel-server` keeps the facts and reports of all hosts in one place. It lists the hosts, what they run, when they last
applied their manifest, and what changed or failed. It has a command line and a web GUI.

The server is optional. Hosts apply their manifests by themselves, with or without a server, and go on when it is down.

## Example of the server

```text
$ sudo caravel-server hosts
NAME  STATE    LAST RUN                        SYSTEM               CARAVEL  LAST SEEN
web1  managed  11:42, 2 changed, 38 unchanged  Debian GNU/Linux 13  0.9.0    online
web2  managed  11:40, nothing to apply         Debian GNU/Linux 13  0.9.0    3 min ago
```

## How the server works

- A host joins once, with a pre-shared key or after an admin approves it. It gets a certificate from the CA of the server.
- The [agent](../guide/agent.md) of the host connects to the server, never the other way around. Hosts need no open port.
- All connections are encrypted. A host that has joined and the server recognize each other by their certificates.
- After each run, the host sends its report, its facts and the list of its installed packages. If the server cannot be
  reached, reports wait on the host.
- The server can keep [modules](modules.md), which hosts download when their manifest uses one. It never runs or unpacks them. A module runs
  as root on the hosts that use it, so be careful about [who may publish](access.md#access-tokens).
- It can keep [versions of Caravel](versions.md), to install it on hosts that cannot reach anything else, and to upgrade it.
- An admin can [run a command](commands.md) as root on many hosts at once. A host can refuse them.
- It does not hold your manifests or your data, and does not decide what a host applies.
- Everything is in one folder on the server. Modules can have [another one](modules.md#store-modules-in-another-folder). No other database is needed.

| Port | For |
|---|---|
| 9140 | Hosts, installing Caravel on them, `caravel validate`, `caravel command`, and publishing and downloading modules |
| 9141 | The web GUI |

## Supported systems and access

The commands of `caravel-server` need root, or the user `caravel-server`, on the server itself. For the web GUI, people
need an [account of their own](access.md#admins-and-viewers). The service does not run as root, and the commands give up root before they open the data.

## Pages about the server

| To do this | Read |
|---|---|
| Install the server | [Installing the server](installation.md), or [in Docker Compose](docker.md) |
| Sign in, and let the first host join | [First sign-in and first host](first-steps.md) |
| Let hosts join, or remove them | [Adding and removing hosts](hosts.md) |
| See runs, failures and installed packages | [Hosts, reports and packages](viewing.md) |
| The same in a browser | [The web GUI](web.md) |
| Sign in there with the accounts of your organization | [Sign in with OpenID Connect](oidc.md) |
| Run a command on many hosts | [Commands on hosts](commands.md) |
| Say who may sign in, and see who did what | [Accounts and the audit log](access.md) |
| Check a manifest with the facts of all hosts | [Checking code for all hosts](validate.md) |
| Keep modules for your hosts | [Keeping modules on the server](modules.md) |
| Install Caravel on hosts from the server, and upgrade it there | [Installing and upgrading Caravel on hosts](versions.md) |
| Make a backup, upgrade or remove the server | [Backups and upgrades](maintenance.md) |
| Find out why a host does not connect | [Connection problems of hosts](troubleshooting.md) |

The reference has every [command](../reference/server-cli.md) and every [setting](../reference/server-toml.md).

[Tutorial 5](../guide/tutorial-servers.md) sets up several hosts, which you can use to try the server.

## Status of the server

Not built yet: applying manifests from the server.

## License

It is free software, under the [AGPL-3.0](https://github.com/caravel-io/caravel/blob/main/server/LICENSE), and you may
use it for any purpose, also in a business. If you change it, and let others use your version over a network or give
it to them, you must offer them its source. Caravel on your hosts is under Apache-2.0, which does not ask for that.
