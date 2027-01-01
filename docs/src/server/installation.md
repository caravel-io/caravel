# Installing the server

This installs the server from a package. It also runs [in Docker Compose](docker.md).

## Requirements

- A Linux machine with systemd for the server. It can be a small one.
- A name or a fixed IP address, under which all hosts can reach it. This page uses `caravel.example.org`.
- TCP port 9140 open on the server, for your hosts only. Hosts need no open port, as they start all
  connections.
- TCP port 9141 for the web GUI, open only to the network that admins use.

## Install the server

Get the package `caravel-server` for your system from the
[releases](https://github.com/caravel-io/caravel/releases). Install it on Debian or Ubuntu:

```sh
sudo apt install ./caravel-server_0.9.0-1_amd64.deb
```

Or on Rocky, Alma or RHEL:

```sh
sudo dnf install ./caravel-server-0.9.0-1.x86_64.rpm
```

Then set it up once, with the name that hosts will use. If they use several names or addresses, give all
of them:

```sh
sudo caravel-server init caravel.example.org
```

```text
created the CA, valid until 2036, fingerprint 9c1e-52d0-7b7a-0f43-e8c2-61fd-3a90-b514
created the pre-shared key, /var/lib/caravel-server/psk
created the account admin
created /etc/caravel/server.toml
caravel-server is running, on port 9140, and the web GUI at https://caravel.example.org:9141
admin can set a password here, once and within a day:
  https://caravel.example.org:9141/welcome/5b0e...
the browser warns about the certificate, which has this SHA-256 fingerprint:
  3E:9A:51:...
```

- The **CA** (certificate authority) makes a certificate for each host. With it, the server and the hosts
  recognize each other.
- The **pre-shared key** lets hosts join without asking you.
- The account **admin** is for the web GUI, and for access tokens. It has no password until you open the link.
- `server.toml` holds the [settings](../reference/server-toml.md).
- The systemd service `caravel-server` runs `caravel-server run`, which is the server itself. You only need that command to start the server by something else than systemd.

If the server has a firewall, open the port. With firewalld, which Red Hat systems use:

```sh
sudo firewall-cmd --permanent --add-port=9140/tcp
sudo firewall-cmd --reload
```

Open port 9141 too, for the web GUI, but only for the network that admins use. This allows it for `192.0.2.0/24`:

```sh
sudo firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="192.0.2.0/24" port port="9141" protocol="tcp" accept'
sudo firewall-cmd --reload
```

The server runs now, but has no hosts yet. Go on with [the first sign-in and the first host](first-steps.md).
