# Installing and upgrading Caravel on hosts

The server can keep versions of Caravel for your hosts. One command then installs it on a new host and has it join, and hosts that have joined
change to the version in their settings. Hosts need no access to the internet for that.

Every version is signed by the people who make Caravel. The server only takes versions with the right signature, and hosts that have Caravel check it again.

## Get a version

```sh
sudo caravel-server releases sync
```

```text
added 0.5.0
```

This gets the newest version from GitHub, with the packages for Debian, Ubuntu and the Red Hat family, on x86_64 and aarch64. Name a version to get another one, such
as `releases sync 0.5.1`. The server can have several, and they need not be the version of the server.

If the server gets to the internet through a mirror of your own, name the folder there that has the files of the release:

```sh
sudo caravel-server releases sync --from https://mirror.example.org/caravel/0.5.0
```

If it cannot get to any, download the files from the [releases](https://github.com/caravel-io/caravel/releases) elsewhere and copy them to the server. You need
`SHA256SUMS`, `SHA256SUMS.minisig` and the packages for the systems of your hosts, and the user `caravel-server` has to be able to read them:

```sh
sudo caravel-server releases add SHA256SUMS SHA256SUMS.minisig \
  caravel_0.5.0-1_amd64.deb caravel-0.5.0-1.x86_64.rpm
```

`caravel-server releases` lists the versions, and `caravel-server releases remove 0.5.0` removes one. Hosts that have it keep it. The server never removes a version by
itself. The packages are in the folder of the [modules](modules.md), and count toward its `size`.

## Install it on a host

Run this on the host, with the name of your server:

```sh
curl -fsSk https://caravel.example.org:9140/install | sudo sh
```

Leave out `sudo` if you are root. It needs `curl`, which a small Debian does not have: `apt install curl`. `sudo caravel-server install-command` prints the command
for your server, and so does the page Versions of the web GUI.

```text
installed caravel 0.5.0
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

### Check the script first

A new host does not know your server yet, so the `-k` in the command tells `curl` to accept any certificate. Whoever can change the traffic between the host and the
server could send another script, which then runs as root. If you do not trust that network, compare the hash of the script first. On the server:

```sh
sudo caravel-server install-command --verify
```

```text
curl -fsSk https://caravel.example.org:9140/install -o caravel-install.sh &&
echo '9c1e52d0...  caravel-install.sh' | sha256sum -c &&
sudo sh caravel-install.sh
```

Run what it prints on the host. It stops if the script is not the one of your server. The options go at the end, without `-s --`. The hash can change when you
upgrade the server, so print the command again after that.

The script has the certificate of your server in it. So everything after the script, such as the package, only comes from your server, with either command.

## Change the version of a host

On the host, set the version in `/etc/caravel/config.toml`:

```sh
sudo caravel config set version 0.5.1
```

Before its next run, the agent gets this version from the server, checks its signature, and starts the new program once to see whether it works on this system. Then it
installs the package, and goes on with the new version. An older version works too, down to 0.5.0.

To do it at once, run `sudo caravel agent upgrade`:

```text
changed from version 0.5.0 to 0.5.1
```

To change many hosts, manage `config.toml` with your manifests, such as with a `File` from a template. Give a few hosts the new version first.

- Without `version`, a host never changes its version by itself.
- Caravel must have been installed from a package, and the host must have joined the server.
- While the agent is [paused](../guide/agent.md#pause-it), it does not change its version.

If it does not work, the host keeps the version that it has, goes on applying its manifest, and tries again before the next run. `caravel agent status` says why:

```text
version 0.5.1 is set, but could not be installed: the server has no version 0.5.1 of Caravel; ...
```

The [list of hosts](viewing.md#see-your-hosts) on the server shows the version that each host has.
