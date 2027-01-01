# Installing and upgrading Caravel on hosts

The server can keep versions of Caravel for your hosts. One command then installs it on a new host and has it join, and hosts that have joined
are upgraded with a click or a command. Hosts need no access to the internet for that.

Every version is signed by the people who make Caravel. The server only takes versions with the right signature, and hosts that have Caravel check it again.

## Get a version of Caravel

```sh
sudo caravel-server releases sync
```

```text
added 0.9.0
```

This gets the newest version from GitHub, with the packages for Debian, Ubuntu and the Red Hat family, on x86_64 and aarch64. Name a version to get another one, such
as `releases sync 0.6.0`. The server can have several, and they need not be the version of the server.

If the server gets to the internet through a mirror of your own, name the folder there that has the files of the release:

```sh
sudo caravel-server releases sync --from https://mirror.example.org/caravel/0.9.0
```

If it cannot get to any, download the files from the [releases](https://github.com/caravel-io/caravel/releases) elsewhere and copy them to the server. You need
`SHA256SUMS`, `SHA256SUMS.minisig` and the packages for the systems of your hosts, and the user `caravel-server` has to be able to read them:

```sh
sudo caravel-server releases add SHA256SUMS SHA256SUMS.minisig \
  caravel_0.9.0-1_amd64.deb caravel-0.9.0-1.x86_64.rpm
```

`caravel-server releases` lists the versions, and `caravel-server releases remove 0.6.0` removes one. Hosts that have it keep it. The server never removes a version by
itself. The packages are in the folder of the [modules](modules.md), and count toward its `size`.

## Install Caravel on a host

Run this on the host, with the name of your server:

```sh
curl -fsSk https://caravel.example.org:9140/install | sudo sh
```

Leave out `sudo` if you are root. It needs `curl`, which a small Debian does not have: `apt install curl`. `sudo caravel-server install-command` prints the command
for your server, and so does "Add a host" in the web GUI.

```text
installed caravel 0.9.0
set the server in /etc/caravel/config.toml
web2 joins caravel.example.org:9140 once an admin approves it there
fingerprint of this host: 27ca-90b1-4f0e-8d36-55ab-c7f2-1e08-6d9b
```

Then [approve the host](hosts.md#let-a-host-join-without-the-key). To have it join without that, save the [pre-shared key](hosts.md#let-a-host-join-with-the-key) in a
file on the host, and name the file:

```sh
curl -fsSk https://caravel.example.org:9140/install | sudo sh -s -- --psk-file /root/psk
```

These options go after `sh -s --`:

| Option | |
|---|---|
| `--psk-file FILE` | Join with the key in this file |
| `--version VERSION` | Install this version, and not the newest one that the server has |
| `--name NAME` | Join under this name, and not the host name |

The command holds no secret, and works on every host. If Caravel is installed already, it only joins, unless `--version` names another version.

If hosts reach the server under several names, `caravel-server install-command NAME` makes the command for another one of the `names` in
[`server.toml`](../reference/server-toml.md).

The `-k` is there because a new host does not know the certificate of your server yet. To compare the hash of the script before it runs, use the command that
`sudo caravel-server install-command --verify` prints.

## Upgrade hosts

The server needs a newer version first: `caravel-server releases sync`, or "Check for updates" in the menu "Admin" of the web GUI, which gets it too.

In the [web GUI](web.md), a host with an older version has a button that upgrades it. On the command line, this upgrades several to the newest version that the server has:

```sh
sudo caravel-server hosts upgrade 'web*'
```

It shows the hosts and asks first. Give a few hosts the new version before all others.

Hosts that do not need it, or cannot get it, are named, and nothing is sent to them:

```text
web1: ok, has 0.9.0 already
web4: skipped, its Caravel is not from a package
```

A host that is up to date counts as a success. One that is skipped does not make the command fail, unless none of the hosts is upgraded or up to date. The reasons are:

- its Caravel is not from a package, so it cannot replace itself
- it has a version before 0.9.0, which does not know this command; [install the new one](#install-caravel-on-a-host) on the host
- it has not sent a report yet, so the server does not know its version

Each host gets the package from the server, checks its signature, and starts the new program once to see whether it works on this system. Then it installs the package, and goes on
with the new version. If another program is installing packages, such as the daily upgrade of the system, it waits for up to two minutes. If anything fails, the host keeps the version
that it has, and the result of the command says why.

An upgrade is one of the [commands on hosts](commands.md), so it needs `orchestration` on the server and on the host. On the host itself, this does the same, also without `orchestration`:

```sh
sudo caravel agent upgrade
```

```text
changed from version 0.8.0 to 0.9.0
```

`sudo caravel agent upgrade 0.8.0` changes to this version, which can be an older one. That is the only way back.

- A host never changes its version by itself.
- Caravel must have been installed from a package, and the host must have joined the server.

The [list of hosts](viewing.md#list-hosts) on the server shows the version that each host has.

## Upgrade the server

Make a [backup](maintenance.md#back-up-the-server) first. Then choose "Check for updates" in the menu "Admin" of the web GUI, and click the button that appears if there is a newer version. Or, on the server:

```sh
sudo caravel-server upgrade
```

The server gets the package from GitHub, checks who signed it, and tries it with your settings and your database before it installs it. It then starts again, and the hosts connect again by themselves. It
asks GitHub only when an admin does this. `sudo systemctl mask caravel-server-upgrade.path` turns the button off.

In a container, [change the version of the image](docker.md#back-up-and-upgrade-the-container) instead.
