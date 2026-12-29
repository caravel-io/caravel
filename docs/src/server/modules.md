# Keeping modules on the server

The server can keep [modules for your hosts](../guide/deploying-modules.md#publish-to-a-caravel-server). Their files are in
`/var/lib/caravel-server/modules`, up to 5 GB in all and 50 MB for each binary. The settings `size` and `file_size` in
[`[modules]`](../reference/server-toml.md) change that. The server always leaves 1 GB of the disk free, or a twentieth of a small disk.

The page [Deploying your modules](../guide/deploying-modules.md#publish-to-a-caravel-server) has how to publish a module, how hosts get it, and how to list,
remove and follow modules on the server. This page is about where the server keeps them.

## Who can download them

Everyone who can reach port 9140, without a token and without joining. So do not put secrets in a module, and mind who can reach the port if the code is not for
everyone. Nobody gets a list of the modules this way: you have to know the name. Publishing always needs an [access
token](access.md#access-tokens).

To allow only hosts that have joined and people with an access token, set this in `/etc/caravel/server.toml`, and restart the server:

```toml
[modules]
public = false
```

Any access token will do then, whatever else it is for.

## Check the files

`caravel-server modules verify` reads every file and compares it with its SHA-256, for example after trouble with a disk.

## Use another folder

To keep them somewhere else, such as on an NFS mount, make a folder there that belongs to the user `caravel-server`:

```sh
sudo install -d -o caravel-server -g caravel-server -m 700 \
  /srv/shared/caravel-modules
```

On an NFS server with `root_squash`, which is the default, root of another machine may not do this. Make the folder on the NFS server then, with the
numbers that `id caravel-server` shows on the Caravel server. Nothing else needs root there, as the service and its commands all run as
`caravel-server`.

Name the folder in `/etc/caravel/server.toml`:

```toml
[modules]
folder = "/srv/shared/caravel-modules"
```

The systemd service may only write to its own folder, so allow this one too. Run `sudo systemctl edit caravel-server`, and enter:

```ini
[Unit]
After=remote-fs.target

[Service]
ReadWritePaths=-/srv/shared/caravel-modules
```

With the `-`, the service also starts if the folder is not there. Then make the folder ready, and restart the server:

```sh
sudo caravel-server modules init
sudo systemctl restart caravel-server
```

`modules init` puts a file `.caravel-modules` in the folder, which says that it belongs to this server. Two servers cannot share a folder.

If the server has modules already, stop it before `modules init`, and copy everything from the old folder, with `.caravel-modules`:

```sh
sudo systemctl stop caravel-server
sudo cp -a /var/lib/caravel-server/modules/. /srv/shared/caravel-modules/
```

**If the mount is not there**, the server notices, as the file `.caravel-modules` is missing, and writes nothing into the empty folder beneath it. Only
modules stop working: hosts still join and send their reports. The log has a warning, and `caravel-server modules` says so too. If the
mount only came after the service had started, restart the service, so that it can write there.

**SELinux**: the packages have no policy of their own for the server, so the folder needs no special label, and neither does an NFS mount.

**The rest of the data must be on a local disk.** `state_dir` holds a database, which a network file system can damage, as its locks do not work
reliably there. The server refuses to open it on NFS, SMB, Ceph, AFS, Lustre and GPFS. To keep a copy on such a system, [back it up](maintenance.md#back-it-up)
there.
