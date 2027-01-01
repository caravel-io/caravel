# Resources

A resource is one thing on a host that Caravel manages. Core has these:

| Resource | Manages |
|---|---|
| [`File`](../reference/file.md) | Files, directories and symbolic links |
| [`FileLine`](../reference/fileline.md) | One line of a file |
| [`Package`](../reference/package.md) | apt and dnf packages |
| [`PackageRepo`](../reference/packagerepo.md) | Where apt and dnf get packages |
| [`Archive`](../reference/archive.md) | Software from a `.tar.gz` or `.zip` |
| [`GitRepo`](../reference/gitrepo.md) | Checkouts of git repositories |
| [`Service`](../reference/service.md) | systemd services |
| [`Timer`](../reference/timer.md) | Commands run on a schedule, by systemd |
| [`Cron`](../reference/cron.md) | Commands run on a schedule, by cron |
| [`Mount`](../reference/mount.md) | Mounted filesystems and `/etc/fstab` |
| [`Sysctl`](../reference/sysctl.md) | Kernel settings |
| [`SelinuxLabel`](../reference/selinuxlabel.md) | The SELinux type of files in a place of your own |
| [`SelinuxPort`](../reference/selinuxport.md) | The SELinux type of a network port |
| [`SelinuxBoolean`](../reference/selinuxboolean.md) | Switches of the SELinux policy |
| [`User`](../reference/user.md) | Local users |
| [`Group`](../reference/group.md) | Local groups |
| [`AuthorizedKey`](../reference/authorizedkey.md) | SSH keys that may log in |
| [`Exec`](../reference/exec.md) | A command, for everything else |

## Declare a resource

A declaration is a function call with a table of parameters:

```lua
caravel.core.File{
  path    = "/tmp/notes",
  content = "remember the anchor\n",
  mode    = "0600",
}
```

It takes effect immediately, before the next line runs. Order matters: declare the
directory before the file inside it, and the package before its service.

Each resource has parameters of its own, which its [reference page](../reference/file.md) lists. A few
others, such as `on_change`, mean the same on every resource: the [metaparameters](#metaparameters). If
many declarations have the same parameters, set those once, as [defaults](#defaults).

## Common tasks

### Files

The content of a file can be written in the manifest (`content`), copied from another file
([`source`](projects.md#copying-files)), downloaded, or built from a [template](templates.md).

To set who can use a file, give it an `owner`, a `group` and a `mode`, with or without content.
Leave one out and Caravel does not touch it on an existing file. Only a new `owner` changes the
`mode` too: the group and others can then no longer write, unless you set a `mode` that lets them.

```lua
caravel.core.File{
  path  = "/etc/myapp.conf",
  owner = "root",
  group = "root",
  mode  = "0640",
}
```

`owner` and `group` take a name, or a number such as `1500`. A number also works if no user has it, which is useful for files
that a container uses.

A link is a file too, with the place that it points to as `target`:

```lua
caravel.core.File{
  path   = "/etc/localtime",
  ensure = "link",
  target = "/usr/share/zoneinfo/Europe/Oslo",
}
```

You can also copy a whole folder. Everything in `source` is copied, and `mode` is the mode of the files.
Directories can also be entered by whoever can read them, so here they get `0755`:

```lua
caravel.core.File{
  path   = "/etc/myapp",
  ensure = "directory",
  source = "files/myapp",
  owner  = "root",
  mode   = "0644",
}
```

Leave `mode` out, and new files get `0644`, or `0755` if they can be executed in `source`.

Files that are in the directory but not in `source` are left alone. Add `purge = true` to
delete them, so that the directory holds exactly what `source` does. `--check` shows first what that would delete. An [encrypted file](secrets.md#encrypted-files)
cannot be in the folder: declare a `File` for it.

To download a file, such as a program that is a single file, give its address as `source`:

```lua
caravel.core.File{
  path   = "/usr/local/bin/jq",
  source = "https://github.com/jqlang/jq/releases/download/jq-1.7.1/jq-linux-amd64",
  sha256 = "5942c9b0934e510ee61eb3e30273f1b3fe2590df93933a93d7c58b81d19c8ff5",
  mode   = "0755",
}
```

`sha256` says exactly which file you want: any other is refused, and the old one stays. The vendor
often publishes it, and `sha256sum <file>` prints it. For a new version, change both `source` and
`sha256`. If you change only `source`, nothing happens, as the file already has the right content.

Without `sha256`, Caravel trusts the server. It downloads again when `source` changes, or when someone
edited the file, but it does not look for a newer file at the same address.

For a `.tar.gz` or `.zip`, use [`Archive`](../reference/archive.md).

Some files should only be written once, such as one that a program or a person goes on to change. With
`replace = false`, the content is only used if there is no file yet. `owner`, `group` and `mode` are still
enforced:

```lua
caravel.core.File{
  path    = "/etc/myapp/local.conf",
  content = "# Settings of this server. Caravel does not change this file.\n",
  replace = false,
}
```

A file or a folder is deleted with `ensure = "absent"`. A folder has to be empty, or the run fails. To
delete one with everything in it, set `force = true`:

```lua
caravel.core.File{
  path   = "/etc/cron.d/old-backup",
  ensure = "absent",
}
caravel.core.File{
  path   = "/opt/old-app",
  ensure = "absent",
  force  = true,
}
```

`force` also lets a `File` replace something of another kind. Without it, the run stops if there is a folder or a link
where you declare a file, or a file where you declare a folder. What is deleted is kept in the [history](history.md), as far
as its limits allow. If something is mounted in the folder, the run stops and nothing is deleted.

If a file belongs to the system or a package, you may want to change only one line of it, which is what `FileLine` does. `match` is a regular
expression for the line to replace. If no line matches, `line` is added at the end, or where
`before` or `after` says. Here that keeps it out of a `Match` block, where it would apply to
only some users. A `PermitRootLogin` inside such a block is left alone too, as with `before`, Caravel only looks above
that place:

```lua
caravel.core.FileLine{
  path     = "/etc/ssh/sshd_config",
  line     = "PermitRootLogin no",
  match    = "^#?PermitRootLogin",
  before   = "^Match",
  validate = "sshd -t -f %s",
}
```

If several different lines match, the run stops and shows two of them, so that you can make
`match` more exact. Leave `match` out to only make sure that the line is there. When you know
what the whole file should hold, use `File`: it is easier to reason about.

A mistake in some files can lock you out, so you can have a file checked before it goes live.
`validate` runs a command on the new version, where `%s` stands for its path. If the
command fails, the old file stays:

```lua
caravel.core.File{
  path     = "/etc/sudoers.d/ops",
  content  = "%ops ALL=(ALL) ALL\n",
  mode     = "0440",
  validate = "visudo -cf %s",
}
```

### Users and SSH keys

When you create a user, declare the groups first. The user is added to `groups` and stays in any
others they were already in; with `exact_groups = true` they are removed from those:

```lua
caravel.core.Group{
  name = "deploy",
}
caravel.core.User{
  name    = "blackbeard",
  comment = "Blackbeard Example",
  shell   = "/bin/bash",
  groups  = { "deploy" },
}
```

`groups` are the groups that a user is in **besides** the primary one. The primary group is the one that the user's new files belong to, and every user has exactly one. A
new user usually gets one with their own name. To choose another, set `group`:

```lua
caravel.core.User{
  name   = "blackbeard",
  group  = "deploy",
  groups = { "adm" },
}
```

A new user cannot log in with a password unless you set one. `password` takes a **hash**, never
the password itself. Make one, then keep it encrypted like any other [secret](secrets.md):

```sh
openssl passwd -6
```

```lua,ignore
caravel.core.User{
  name     = "blackbeard",
  password = data.blackbeard_password_hash,
}
```

An account can have an end date, or be locked. Both stop every way to log in, also with an SSH key. A lock of only the password, as
with `passwd -l` or `usermod -L`, does not do that:

```lua
caravel.core.User{
  name    = "carl",
  comment = "Carl Contractor",
  expires = "2027-06-30",
}
caravel.core.User{
  name   = "mary",
  locked = true,
}
```

Mary keeps the files, the password and the keys, so `locked = false` is enough to let Mary in again. If you remove the line instead,
the account stays as it is, as Caravel only changes what you declare. Neither one ends what is running. To end
that too, use `loginctl terminate-user mary`. Cron runs no more jobs of an account that is locked or has expired, so do not lock
the user of a service. With a password from a server, such as LDAP, the lock belongs there, and Caravel refuses it
for a user who is not local.

To let someone log in with an SSH key, declare an `AuthorizedKey`. By default the key goes in the user's own
`~/.ssh/authorized_keys`:

```lua
caravel.core.AuthorizedKey{
  user = "blackbeard",
  key  = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g blackbeard@laptop",
}
```

Users can add keys of their own there. To let only root decide, keep the keys somewhere else
with `path`, make root the `owner`, and tell sshd to look there. sshd then no longer reads the files in the home
directories, which on Debian and Ubuntu include `~/.ssh/authorized_keys2`. `%u` is the user's name. If others can write to
the folder or to one above it, sshd ignores the keys, and Caravel warns about that:

```lua
caravel.core.File{
  path   = "/etc/ssh/keys",
  ensure = "directory",
}
caravel.core.AuthorizedKey{
  user  = "blackbeard",
  path  = "/etc/ssh/keys/blackbeard",
  owner = "root",
  key   = {
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g blackbeard@laptop",
  },
  exact = true,
}
local conf = caravel.core.FileLine{
  path     = "/etc/ssh/sshd_config",
  line     = "AuthorizedKeysFile /etc/ssh/keys/%u",
  match    = "^#?AuthorizedKeysFile",
  before   = "^Match",
  validate = "sshd -t -f %s",
}
caravel.core.Service{
  name      = "sshd",
  reload_if = { conf.changed },
}
```

The keys come before the setting, so that nobody is locked out in between. That includes you:
once sshd reads only `/etc/ssh/keys`, a user without a file there cannot log in with a key.

**Do not leave out `owner` here.** The file belongs to `blackbeard` by default, wherever it is, and
its owner can add keys even in a directory that only root can change. `owner`, `group` and
`mode` mean the same on every resource that creates a file.

`exact = true` removes every key that is not listed, so deleting a line from your code takes
that key off the servers. Without it, Caravel only adds keys. To remove one, declare it with
`ensure = "absent"`.

When you remove a user, their home directory is kept unless you ask for it to go:

```lua
caravel.core.User{
  name        = "mary",
  ensure      = "absent",
  remove_home = true,
}
```

### Packages

One declaration can install several packages, and another can remove one:

```lua
caravel.core.Package{
  name = { "curl", "jq" },
}
caravel.core.Package{
  name   = "telnet",
  ensure = "absent",
}
```

Everything that is missing from a list is installed by a single run of apt or dnf, which is faster than a declaration for each package.

`ensure = "latest"` also upgrades a package whenever a newer one is available, and
`version = "1.26.*"` holds it to a version.

A package can also come from a file, such as one that a vendor gives you, or that you built yourself:

```lua
caravel.core.Package{
  name   = "myapp",
  source = "/opt/packages/myapp_1.2.0_amd64.deb",
}
```

`name` is the package in the file, as `dpkg-deb --field FILE Package` or `rpm -qp --qf '%{NAME}\n' FILE` prints it. Another package in the file is an
error. The version is that of the file: it is installed if the package is missing or has another version, which can be a
downgrade. For an upgrade, point `source` to the new file, or put the new file in the place of the old one. What the package needs comes from the repositories.

`source` can also be a file of the project, such as `"files/myapp.rpm"`, or an address. Set `sha256` for an address, as a package has control of the whole
machine:

```lua
caravel.core.Package{
  name   = "myapp",
  source = "https://example.org/myapp-1.2.0-1.x86_64.rpm",
  sha256 = "5942c9b0934e510ee61eb3e30273f1b3fe2590df93933a93d7c58b81d19c8ff5",
}
```

Neither apt nor dnf looks at the signature of such a file by default, so keep it where only root can write. For more than a few packages, or if they
should be upgraded with everything else, a repository is better.

If the package is in an archive, unpack that first:

```lua
caravel.core.Exec{
  command = "tar -xzf /opt/vendor/myapp.tar.gz -C /opt/vendor",
  creates = "/opt/vendor/myapp-1.2.0.x86_64.rpm",
}

caravel.core.Package{
  name   = "myapp",
  source = "/opt/vendor/myapp-1.2.0.x86_64.rpm",
}
```

There is no need for `apt update`. Caravel refreshes the package index itself before it installs
something, and for `"latest"` if it last did so more than an hour ago. When everything is
installed, it does not contact the mirrors. See the
[reference](../reference/package.md).

To install from another repository, declare that repository before the package. The package index is
refreshed when it changes:

```lua
caravel.core.PackageRepo{
  name       = "docker",
  url        = "https://download.docker.com/linux/debian",
  suites     = { "trixie" },
  components = { "stable" },
  key        = "https://download.docker.com/linux/debian/gpg",
}
caravel.core.Package{
  name = "docker-ce",
}
```

On RHEL leave out `suites` and `components`, and use dnf's own variables in the address, such as
`https://download.docker.com/linux/rhel/$releasever/$basearch/stable`. Some repositories, such as EPEL, publish a list of
mirrors instead. Set `metalink` or `mirrorlist` to its address, and leave out `url`.

A project for both families needs one declaration for each, chosen with `if facts.os.family == "debian" then`, as in the
[reference](../reference/packagerepo.md): apt needs `suites`, and dnf refuses them. `caravel lint` does not look at the system, so
only `caravel apply --check` on a host finds a declaration for the wrong family.

On Debian and Ubuntu, set `architectures = { "amd64" }` if the system is set up for another architecture as well, and
the repository does not have packages for it.

`key` proves that packages are genuine. A key from an address is downloaded once and then
trusted, so a new server trusts whatever is there that day. To be sure, use one of these:

- Set `key_fingerprint` to the fingerprint that the vendor publishes, with or without its spaces.
  Any other key is then refused. If they do not publish one, `gpg --show-keys <file>` prints it.
- Keep the key in your project, as in `key = "files/docker.asc"`.

When a repository changes its key, the one on your servers stays until you change `key` or
`key_fingerprint`.

Software that has no package often comes as an archive. Give it a folder of its own, and a link to put a
command on everyone's `PATH`:

```lua
caravel.core.Archive{
  path   = "/opt/node",
  source = "https://nodejs.org/dist/v24.0.0/node-v24.0.0-linux-x64.tar.xz",
  strip  = 1,
}
caravel.core.File{
  path   = "/usr/local/bin/node",
  ensure = "link",
  target = "/opt/node/bin/node",
}
```

Everything in that archive is in a folder called `node-v24.0.0-linux-x64`. `strip = 1` leaves it
out, so that you get `/opt/node/bin` and not `/opt/node/node-v24.0.0-linux-x64/bin`.

To upgrade, change `source`. The new version is unpacked first, then **the whole folder is
replaced**, so nothing of the old version stays behind. Neither does anything you added, so keep
configuration and data somewhere else.

Set `sha256` to be sure of what you get: any other archive is refused. The vendor often
publishes it, and `sha256sum <file>` prints it. Without it, Caravel trusts the server, and
downloads again only when `source` changes. An address that always has the latest version, such
as `.../latest.tar.gz`, is then downloaded once and never updated.

So that a broken or hostile archive cannot fill the disk, Caravel stops if the download, or what comes out of it, takes
more than 10 GB. For something larger, set `max_size`, such as `max_size = "50GB"`.

`GitRepo` checks out a git repository, where `ref` is a branch, a tag or a full commit:

```lua
caravel.core.Package{
  name = "git",
}
local code = caravel.core.GitRepo{
  path   = "/srv/app",
  source = "https://github.com/example/app.git",
  ref    = "main",
  owner  = "app",
}
caravel.core.Service{
  name       = "myapp",
  restart_if = { code.changed },
}
```

With a branch, every run moves to its latest commit, so whoever can push to it decides what runs
on your servers. A tag or commit stays where it is until you change `ref`.

If someone edited files in the checkout, or made commits there, the run stops and says so. Set
`force = true` to throw such changes away instead. Files that git does not know or ignores, such as logs
and local settings, are left alone. If a new commit brings a file of the same name, the run stops
rather than overwrite yours: move it away, or set `force = true`.

`ensure = "absent"` deletes the checkout. It stops if there is anything in it that would be lost, which are edits, commits that
are not on the server, and files that git does not know or ignores. Again, `force = true` deletes it anyway.

If a run is stopped while it writes the files of a new commit, the next run completes that, and
the restart still happens.

For a private repository, use its SSH address, and set `ssh_key` to a key that may read it. On
GitHub and GitLab you can add a **deploy key** for that, which opens only that repository. Git
runs as `owner`, so that user must own the key. The server must be in `known_hosts`, as nobody is
there to confirm it:

```lua
caravel.core.File{
  path   = "/etc/ssh/ssh_known_hosts",
  source = "files/known_hosts",
}
caravel.core.File{
  path   = "/etc/app-deploy-key",
  source = "data/web1/app-key.age",
  owner  = "app",
  mode   = "0600",
}
caravel.core.GitRepo{
  path    = "/srv/app",
  source  = "git@github.com:example/app.git",
  owner   = "app",
  ssh_key = "/etc/app-deploy-key",
}
```

`ssh-keyscan github.com` prints the lines for `files/known_hosts`. Compare them with what the
server's owner publishes. Without `ssh_key`, git uses the user's own keys, as in their `~/.ssh`.

Two more options are off unless you set them. `submodules = true` checks out the repository's
submodules too, and deletes the files of one that a new commit no longer has. `shallow = true` leaves out the history, which is faster for a large repository,
but breaks builds that take their version from `git describe`.

### Services and schedules

This turns a service off, now and at boot:

```lua
caravel.core.Service{
  name   = "cups",
  ensure = "stopped",
  enable = false,
}
```

To change the unit of a package, such as its limits, put a drop-in beside it with `File`. You do not need an `Exec` for `systemctl daemon-reload`, as `Service` runs it by itself when systemd has not
read a changed unit file or drop-in yet:

```lua
caravel.core.File{
  path   = "/etc/systemd/system/nginx.service.d",
  ensure = "directory",
}

local override = caravel.core.File{
  path    = "/etc/systemd/system/nginx.service.d/override.conf",
  content = "[Service]\nLimitNOFILE=65536\n",
}

caravel.core.Service{
  name       = "nginx",
  ensure     = "running",
  restart_if = { override.changed },
}
```

```text
changed: File /etc/systemd/system/nginx.service.d/override.conf (content)
changed: Service nginx (daemon-reload, restarted)
```

To run a command on a schedule, use a `Timer`:

```lua
caravel.core.Timer{
  name     = "clean-cache",
  command  = "find /var/cache/app -type f -mtime +7 -delete",
  schedule = "Sun 03:00",
}
```

`schedule` is what systemd calls a calendar event. `"daily"` is midnight, `"Mon..Fri 02:30"` is
weekday mornings, and `"*:0/15"` is every 15 minutes. To check one, and see when it is due next,
run `systemd-analyze calendar "Sun 03:00"`.

Set `timeout`, such as `timeout = "2h"`, to stop a command that takes longer than it ever should. Otherwise one that hangs
stays there, and systemd does not start the next one.

If someone changes the command, user, schedule or another declared setting with `systemctl edit`, the next run takes that
change away again, shows it, and keeps the file in the [history](history.md). Changes to anything else, such as `Nice=`, stay.

If the server is off at that time, the command waits for the next one. Set `persistent = true` to
run it at boot instead.

To also run it at other times, call `run`, such as when its configuration changes:

```lua
local index = caravel.core.Timer{
  name     = "update-index",
  command  = "/usr/local/bin/update-index",
  schedule = "hourly",
}
caravel.core.File{
  path      = "/etc/update-index.conf",
  content   = "depth = 3\n",
  on_change = index.run,
}
```

A `Timer` writes two unit files, `clean-cache.timer` and `clean-cache.service`, so its name must not be
that of a service that exists. For a program called `myapp`, name the timer after what it does, such
as `myapp-backup`.

`systemctl list-timers` shows what is scheduled, and `journalctl -u clean-cache` what a command
printed.

If you would rather use cron, [`Cron`](../reference/cron.md) takes the same parameters and a cron
schedule. It has no `run` or `persistent`. cron has to be installed and running, which it is not on
every system. On Debian and Ubuntu:

```lua
caravel.core.Package{
  name = "cron",
}
caravel.core.Service{
  name   = "cron",
  ensure = "running",
  enable = true,
}
caravel.core.Cron{
  name     = "clean-cache",
  command  = "find /var/cache/app -type f -mtime +7 -delete",
  schedule = "0 3 * * sun",
}
```

On RHEL the package is `cronie`, and the service `crond`. cron says little about a schedule that it does
not understand, so Caravel refuses one that would never run, such as `22-6` for the night, which is written `22-23,0-6`. If cron is not running, Caravel warns.

### Filesystems and kernel settings

`Mount` mounts a disk, now and at every boot. The directory has to be there, so it is declared first. `blkid` shows the UUID of
each disk:

```lua
caravel.core.File{
  path   = "/srv/data",
  ensure = "directory",
}
caravel.core.Mount{
  path    = "/srv/data",
  source  = "UUID=3e6be9de-8139-11d1-9106-a43f08d823a6",
  type    = "ext4",
  options = { "noatime", "nofail" },
}
```

`nofail` lets the server boot when the disk is missing. Without it, it can stop and wait for
someone at the console.

Caravel compares `options` with `/etc/fstab`. The longer list that `mount` shows, such as
`rw,relatime`, is what the system made of them, and is not a difference. If another disk is mounted there than
the line says, the run stops. There is a warning if a disk has turned read-only, which Linux does after an error on it.

You can change `source` to another name of the same disk, such as from `/dev/sdb1` to its `UUID=`. That changes the line and leaves
the disk mounted.

To list something in `/etc/fstab` that is mounted by hand, use `ensure = "unmounted"` with the option `noauto`.

To unmount something and take it out of `/etc/fstab`:

```lua
caravel.core.Mount{
  path   = "/srv/old",
  ensure = "absent",
}
```

`Sysctl` changes a kernel setting, now and after a restart. `sysctl -a` lists them all:

```lua
caravel.core.Sysctl{
  name  = "vm.swappiness",
  value = 10,
}
```

### SELinux

Red Hat Enterprise Linux and its rebuilds come with SELinux switched on. A service in a place that is not
the usual one, or on another port, then needs a rule. This lets a web server serve `/srv/site` on
port 8081, and pass requests on to a program behind it:

```lua
if facts.system.selinux ~= "disabled" then
  caravel.core.Package{
    name = "policycoreutils-python-utils",
  }
  caravel.core.SelinuxPort{
    port = 8081,
    type = "http_port_t",
  }
  caravel.core.SelinuxLabel{
    path = "/srv/site",
    type = "httpd_sys_content_t",
  }
  caravel.core.SelinuxBoolean{
    name  = "httpd_can_network_connect",
    value = true,
  }
end
```

Debian and Ubuntu do not use SELinux unless you set it up, so the `if` leaves them alone. The page on
[SELinux](selinux.md) explains what it is, how to see that it is in the way, and how to find these names.

## What a declaration manages

`ensure` has a default, so declaring a file or package creates or installs it if it is
missing. There is no read-only lookup. A bare `Service` is the exception: it changes
nothing unless you set `ensure` or `enable`.

Deleting a declaration does not undo it. Caravel only looks after what is declared, so to
remove something, declare it with `ensure = "absent"`.

You may declare the same thing, such as one file or package, more than once. Caravel runs your code from top to bottom, so
each declaration does what it says when its turn comes, and the last one decides how things are after the run. If two of them
say the same, the second has nothing to do. If they differ, every run makes both changes, one after the other, and reports
them.

Two things are errors, as one declaration would delete what another one made: a file that you declare in a
folder that is copied with `purge = true` and whose `source` does not have it, also if another resource such as `Cron` or
`FileLine` writes that file, or one of a module in Rust that [says so](modules.md#files-that-a-purge-would-delete), and an `AuthorizedKey` that is not in the list
of another one with `exact = true` for the same user.

## Defaults

When many declarations have the same parameters, `with` makes a resource that has them already:

```lua
local BackupFile = caravel.core.File.with{
  owner = "backup",
  group = "backup",
  mode  = "0640",
}

BackupFile{
  path    = "/etc/backup/folders",
  content = "/etc\n/srv\n",
}
BackupFile{
  path    = "/etc/backup/exclude",
  content = "*.tmp\n",
}
BackupFile{
  path   = "/etc/backup/run.sh",
  source = "/opt/backup/run.sh",
  mode   = "0750",
}
```

What a declaration sets itself wins, as `mode` does in the last line. Every resource has `with`, also those
of [modules](modules.md).

Any parameter can be a default, also one that is required, such as the `schedule` of a `Cron`. A declaration
then need not have it.

Defaults only count for what you declare with the new name. `caravel.core.File` stays as it is, and so do
declarations in other files and in modules. To use the same defaults in several files, put them in a file of
their own and [`require`](projects.md#splitting-code-with-require) it:

```lua,ignore
-- lib/backup.cvl
return {
  File = caravel.core.File.with{
    owner = "backup",
    group = "backup",
    mode  = "0640",
  },
}
```

```lua,ignore
-- manifests/profile/backup.cvl
local backup = require("lib/backup")
backup.File{
  path    = "/etc/backup/folders",
  content = "/etc\n/srv\n",
}
```

A value in a declaration replaces the default as a whole. This is also so for a table,
such as `environment` or `vars`, a list, such as `groups`, and `on_change`. Nothing is combined. To add to
a table, use `caravel.merge`:

```lua
local common = {
  LANG = "C.UTF-8",
  BACKUP_HOST = "backup1",
}
local Backup = caravel.core.Exec.with{
  user        = "backup",
  environment = common,
}

Backup{
  command = "/opt/backup/run.sh",
}
Backup{
  command     = "/opt/backup/verify.sh",
  environment = caravel.merge(common, {
    VERBOSE = "1",
  }),
}
```

You can put defaults on top of defaults, as the result has `with` too. It adds to the defaults, and replaces those with the
same name. `BackupFile` itself does not change:

```lua
local BackupFile = caravel.core.File.with{
  owner = "backup",
  group = "backup",
  mode  = "0640",
}
local BackupScript = BackupFile.with{
  mode = "0750",
}
```

A declaration can give another value, but cannot take a default away. `mode = nil` does
nothing, as Lua cannot tell it apart from leaving `mode` out. Declare the resource with its own name instead, as
in `caravel.core.File{ ... }`.

A parameter that does not exist, and text where a number or `true` belongs or the other way round, are
errors at the line of `with`. Everything else is found at the line of the declaration that uses the defaults: a value
that is not allowed, such as `ensure = "gone"`, parameters that do not go together, and a required one that is
missing.

In the editor, parameters are completed and checked, in `with{ ... }` and in declarations with the new name. The editor
does not report a required parameter that is missing there, as it does not know which ones have a default.
`caravel lint` does.

## Handles

A declaration returns a handle describing the resource afterward, plus `changed`, which
says whether this run changed it. The reference lists each resource's properties:

```lua
local notes = caravel.core.File{
  path = "/tmp/notes",
}
print(notes.owner, notes.mode, notes.changed)
```

```lua
local nginx = caravel.core.Package{
  name = "nginx",
}
if nginx.changed then
  print("installed " .. tostring(nginx.version))
end
```

A property is read when your code asks for it. So it is right also after something else changed it:

```lua
local notes = caravel.core.File{
  path    = "/tmp/notes",
  content = "one\n",
}
print(notes.content) -- one

caravel.core.FileLine{
  path = "/tmp/notes",
  line = "two",
}
print(notes.content) -- one, two
```

Each time, Caravel looks again. If you need a value several times and it cannot change in between, put it in a variable of your own. Only what an
`Exec` printed is kept, as a command cannot be asked again.

With `--check`, nothing is changed, so what a resource would change is not known: a text is `(unknown)`, a list is empty, and anything else is `nil`. That includes what could
change along with it, such as the size of a file with its content, and what an earlier resource would change, such as a file in an `Archive`.

`content` of a `File` is `nil`, with a warning, if the file is larger than 16 MiB or is not text.

The reference says of a property when it is `nil`. In your editor, its type then ends in `?`, as in `version: string?`. One without a
`?` always has a value in a run, so it needs no default. What it is in `caravel lint`, which does not look at the system, is
explained in [Unknown values in `lint` and `validate`](projects.md#unknown-values-in-lint-and-validate).

### Read something without managing it

`get` returns the properties of something that is already there, and manages nothing:

```lua
local hosts = caravel.core.File.get{
  path = "/etc/hosts",
}
print(hosts.owner, hosts.modified)

local blackbeard = caravel.core.User.get{
  name = "blackbeard",
}
print(blackbeard.home, blackbeard.shell)
```

It takes only what says which one you mean, such as `path` or `name`. It is an error if there is no such thing. With `--check` it is not, as an earlier
resource may be what makes it: the properties are then not known.

What it returns has no `changed` and no methods such as `restart`, and it is not in the report. The resources that have it say so in the
[reference](../reference/file.md). `Exec` and `FileLine` do not have it.

## Metaparameters

The [reference](../reference/file.md) lists each resource's own parameters first, then its
**metaparameters**. These are about how Caravel treats the resource, not what it manages, and
mean the same wherever they appear:

| Name | Accepted by | Description |
|---|---|---|
| `on_change` | every resource | [What to run](reacting.md) if the resource changed |
| `sensitive` | `File`, `FileLine`, `Exec`, `PackageRepo`, and those of [modules in Rust](modules.md#writing-a-module-in-rust) that have it | Keep the details off the screen and out of reports. [The history](history.md) still keeps old versions of such files, where only root can read them. A decrypted [secret](secrets.md#secrets-in-output-and-reports) turns it on by itself |

## Commands with `Exec`

`Exec` is for work no other resource covers. Caravel cannot tell whether a command has
already done its job, so it runs every time unless a **guard** says to skip:

```lua
caravel.core.Exec{
  command = "date > /tmp/first-run",
  creates = "/tmp/first-run",
}
```

The guards are `creates` (skip if a path exists), `unless` (skip if a command succeeds)
and `onlyif` (skip if a command fails). Guard commands also run in check mode, so they
must not change anything.

Use `user` to run the command and its guards as someone else:

```lua
caravel.core.Exec{
  command = "git clone https://git.example.org/app.git",
  creates = "/srv/app/app",
  cwd     = "/srv/app",
  user    = "app",
}
```

A command gets a fixed environment, not your shell's. Add variables with `environment`,
and see the [reference](../reference/exec.md) for timeouts, retries and exit codes.
