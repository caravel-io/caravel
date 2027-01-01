# Backups and upgrades

## Back up the server

```sh
sudo caravel-server backup /root/caravel-server.tar.gz
```

```text
saved /root/caravel-server.tar.gz, 12.4 MB
```

The server goes on working meanwhile. Hosts join and report, and modules are published, without waiting. All of the database in the backup is
from one moment. If a module is removed while a backup is being made, its files are deleted later.

| In the backup | |
|---|---|
| `/var/lib/caravel-server` | The database, the CA, the pre-shared key, and the certificate that the server made for the web GUI |
| The modules | Also from [another folder](modules.md#store-modules-in-another-folder). `--no-modules` leaves their files out |
| The [versions of Caravel](versions.md) for hosts | They are in the same folder, so `--no-modules` leaves their files out too. `caravel-server releases sync VERSION` gets one again |
| `/etc/caravel/server.toml` | The settings |

A certificate of your own for the web GUI, `cert` and `key` in `server.toml`, is not in it, and neither is the `client_secret_file` of [`[web.oidc]`](oidc.md).

**Whoever has this file can pose as your server**, so keep it as safe as a root password. Only root can read it. Keep a copy on another machine:
if you lose the server and have no backup, every host has to join again.

The file is only there once it is complete. If something goes wrong, the command fails, and an older backup under this name stays as it was. The
backup needs as much free space in `/var/lib/caravel-server` as the database, for a short time. `-` instead of a file writes it to standard output.

To make one every night with Caravel, and keep those of 14 days:

```lua
caravel.core.File{
  path   = "/var/backups/caravel-server",
  ensure = "directory",
  mode   = "0700",
}

caravel.core.Timer{
  name     = "backup-caravel-server",
  command  = "caravel-server backup /var/backups/caravel-server/$(date +%F).tar.gz && find /var/backups/caravel-server -name '*.tar.gz' -mtime +14 -delete",
  schedule = "daily",
}
```

## Restore a backup

Install the package `caravel-server` on the machine, but do not run `init`. If the server ran there before, stop it, and move the old data away, as
it must not mix with that of the backup:

```sh
sudo systemctl stop caravel-server
sudo mv /var/lib/caravel-server /var/lib/caravel-server.old
```

Then unpack the backup, and start the server:

```sh
sudo tar -xzf caravel-server.tar.gz -C /
sudo systemctl enable --now caravel-server
```

The hosts must reach the machine under one of the `names` in `server.toml`. They then connect by themselves.

Everything is as it was when the backup was made:

- Hosts, accounts and access tokens that you **removed** since then are back. Remove them again.
- If you changed the pre-shared key since then, the old one works again. Change it with `caravel-server psk rotate`.
- Hosts that joined since then have to join again.

`sudo caravel-server modules verify` checks that all files of the modules are there.

## Upgrade or remove the server

This is about the server itself. [Upgrading hosts](versions.md#upgrade-hosts) is separate.

`sudo caravel-server upgrade` gets the newest version and installs it: see the [Installing and upgrading Caravel on hosts](versions.md) page, under [Upgrade the server](versions.md#upgrade-the-server). You can also install the
package of the new version as you did the first time. Both restart the server, and hosts connect again by themselves.

Removing the package stops the server, and leaves `/var/lib/caravel-server` and `/etc/caravel/server.toml` in
place. Delete them yourself if you do not need them any more. Hosts keep trying to reach the server until you remove
`[server]` from their settings.
