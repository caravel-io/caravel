# Resources

A resource is one thing on a host that Caravel manages. There are fifteen:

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
| [`User`](../reference/user.md) | Local users |
| [`Group`](../reference/group.md) | Local groups |
| [`AuthorizedKey`](../reference/authorizedkey.md) | SSH keys that may log in |
| [`Exec`](../reference/exec.md) | A command, for everything else |

## Declaring

A declaration is a function call with a table of parameters:

```lua
caravel.core.File{
  path = "/tmp/notes",
  content = "remember the anchor\n",
  mode = "0600",
}
```

It takes effect immediately, before the next line runs. Order matters: declare the
directory before the file inside it, and the package before its service.

## Common tasks

### Files

The content of a file can be written in the manifest (`content`), copied from another file
([`source`](projects.md#copying-files)) or built from a [template](templates.md).

**Set who can use a file.** `owner`, `group` and `mode` can go with or without content.
Leave one out and Caravel does not touch it on an existing file:

```lua
caravel.core.File{
  path = "/etc/myapp.conf",
  owner = "root",
  group = "root",
  mode = "0640",
}
```

**Point a link somewhere:**

```lua
caravel.core.File{
  path = "/etc/localtime",
  ensure = "link",
  target = "/usr/share/zoneinfo/Europe/Oslo",
}
```

**Copy a folder.** Everything in `source` is copied, and `mode` is the mode of the files.
Directories can also be entered by whoever can read them, so here they get `0755`:

```lua
caravel.core.File{
  path = "/etc/myapp",
  ensure = "directory",
  source = "files/myapp",
  owner = "root",
  mode = "0644",
}
```

Files that are in the directory but not in `source` are left alone. Add `purge = true` to
delete them, so that the directory holds exactly what `source` does. Look at the result of
`--check` first. An [encrypted file](secrets.md#whole-files)
cannot be in the folder: declare a `File` for it.

**Change one line of a file** that the system or a package looks after. `match` is a regular
expression for the line to replace. If no line matches, `line` is added at the end, or where
`before` or `after` says. Here that keeps it out of a `Match` block, where it would apply to
only some users:

```lua
caravel.core.FileLine{
  path = "/etc/ssh/sshd_config",
  line = "PermitRootLogin no",
  match = "^#?PermitRootLogin",
  before = "^Match",
  validate = "sshd -t -f %s",
}
```

If several different lines match, the run stops and shows two of them, so that you can make
`match` more exact. Leave `match` out to only make sure that the line is there. When you know
what the whole file should hold, use `File`: it is easier to reason about.

**Check a file before it goes live.** A mistake in some files can lock you out.
`validate` runs a command on the new version, where `%s` stands for its path. If the
command fails, the old file stays:

```lua
caravel.core.File{
  path = "/etc/sudoers.d/ops",
  content = "%ops ALL=(ALL) ALL\n",
  mode = "0440",
  validate = "visudo -cf %s",
}
```

### Users and SSH keys

**Create a user.** Declare the groups first. The user is added to `groups` and stays in any
others they were already in; with `exact_groups = true` they are removed from those:

```lua
caravel.core.Group{
  name = "deploy",
}
caravel.core.User{
  name = "ann",
  comment = "Ann Example",
  shell = "/bin/bash",
  groups = { "deploy" },
}
```

A new user cannot log in with a password unless you set one. `password` takes a **hash**, never
the password itself. Make one, then keep it encrypted like any other [secret](secrets.md):

```sh
openssl passwd -6
```

```lua,ignore
caravel.core.User{
  name = "ann",
  password = data.ann_password_hash,
}
```

**Let someone log in with an SSH key.** By default it goes in the user's own
`~/.ssh/authorized_keys`:

```lua
caravel.core.AuthorizedKey{
  user = "ann",
  key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g ann@laptop",
}
```

Users can add keys of their own there. To let only root decide, keep the keys somewhere else
with `path`, make root the `owner`, and tell sshd to look there. `%u` is the user's name:

```lua
local sshd = caravel.core.Service{
  name = "sshd",
}
caravel.core.File{
  path = "/etc/ssh/keys",
  ensure = "directory",
}
caravel.core.AuthorizedKey{
  user = "ann",
  path = "/etc/ssh/keys/ann",
  owner = "root",
  keys = {
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g ann@laptop",
  },
  exact = true,
}
caravel.core.FileLine{
  path = "/etc/ssh/sshd_config",
  line = "AuthorizedKeysFile /etc/ssh/keys/%u",
  match = "^#?AuthorizedKeysFile",
  before = "^Match",
  validate = "sshd -t -f %s",
  on_change = sshd.reload,
}
```

The keys come before the setting, so that nobody is locked out in between. That includes you:
once sshd reads only `/etc/ssh/keys`, a user without a file there cannot log in with a key.

**Do not leave out `owner` here.** The file belongs to `ann` by default, wherever it is, and
its owner can add keys even in a directory that only root can change. `owner`, `group` and
`mode` mean the same on every resource that creates a file.

`exact = true` removes every key that is not listed, so deleting a line from your code takes
that key off the servers. Without it, Caravel only adds keys. To remove one, declare it with
`ensure = "absent"`.

**Remove a user.** Their home directory is kept unless you ask for it to go:

```lua
caravel.core.User{
  name = "bob",
  ensure = "absent",
  remove_home = true,
}
```

### Packages

**Install several packages, and remove one:**

```lua
caravel.core.Package{
  names = { "curl", "jq" },
  refresh = true,
}
caravel.core.Package{
  name = "telnet",
  ensure = "absent",
}
```

`ensure = "latest"` also upgrades a package whenever a newer one is available, and
`version = "1.26.*"` holds it to a version.

**Install from another repository.** Declare the repository first. The package index is
refreshed when it changes:

```lua
caravel.core.PackageRepo{
  name = "docker",
  url = "https://download.docker.com/linux/debian",
  suites = { "trixie" },
  components = { "stable" },
  key = "https://download.docker.com/linux/debian/gpg",
}
caravel.core.Package{
  name = "docker-ce",
}
```

On RHEL leave out `suites` and `components`, and use dnf's own variables in the address, such as
`https://download.docker.com/linux/rhel/$releasever/$basearch/stable`.

`key` proves that packages are genuine. A key from an address is downloaded once and then
trusted, so a new server trusts whatever is there that day. To be sure, use one of these:

- Set `key_fingerprint` to the fingerprint that the vendor publishes, with or without its spaces.
  Any other key is then refused. If they do not publish one, `gpg --show-keys <file>` prints it.
- Keep the key in your project, as in `key = "files/docker.asc"`.

When a repository changes its key, the one on your servers stays until you change `key` or
`key_fingerprint`.

**Unpack software that has no package.** Give it a folder of its own, and a link to put a
command on everyone's `PATH`:

```lua
caravel.core.Archive{
  path = "/opt/node",
  source = "https://nodejs.org/dist/v24.0.0/node-v24.0.0-linux-x64.tar.xz",
  strip = 1,
}
caravel.core.File{
  path = "/usr/local/bin/node",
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

**Check out a git repository.** `ref` is a branch, a tag or a full commit:

```lua
caravel.core.Package{
  name = "git",
}
local app = caravel.core.Service{
  name = "myapp",
}
caravel.core.GitRepo{
  path = "/srv/app",
  source = "https://github.com/example/app.git",
  ref = "main",
  owner = "app",
  on_change = app.restart,
}
```

With a branch, every run moves to its latest commit, so whoever can push to it decides what runs
on your servers. A tag or commit stays where it is until you change `ref`.

If someone edited files in the checkout, or made commits there, the run stops and says so. Set
`force = true` to throw such changes away instead. Files that git does not know, such as logs,
are left alone.

For a private repository, use its SSH address, and set `ssh_key` to a key that may read it. On
GitHub and GitLab you can add a **deploy key** for that, which opens only that repository. Git
runs as `owner`, so that user must own the key. The server must be in `known_hosts`, as nobody is
there to confirm it:

```lua
caravel.core.File{
  path = "/etc/ssh/ssh_known_hosts",
  source = "files/known_hosts",
}
caravel.core.File{
  path = "/etc/app-deploy-key",
  source = "data/web1/app-key.age",
  owner = "app",
  mode = "0600",
}
caravel.core.GitRepo{
  path = "/srv/app",
  source = "git@github.com:example/app.git",
  owner = "app",
  ssh_key = "/etc/app-deploy-key",
}
```

`ssh-keyscan github.com` prints the lines for `files/known_hosts`. Compare them with what the
server's owner publishes. Without `ssh_key`, git uses the user's own keys, as in their `~/.ssh`.

Two more options are off unless you set them. `submodules = true` checks out the repository's
submodules too. `shallow = true` leaves out the history, which is faster for a large repository,
but breaks builds that take their version from `git describe`.

### Services and schedules

**Turn a service off**, now and at boot:

```lua
caravel.core.Service{
  name = "cups",
  ensure = "stopped",
  enable = false,
}
```

**Run a command on a schedule:**

```lua
caravel.core.Timer{
  name = "clean-cache",
  command = "find /var/cache/app -type f -mtime +7 -delete",
  schedule = "Sun 03:00",
}
```

`schedule` is what systemd calls a calendar event. `"daily"` is midnight, `"Mon..Fri 02:30"` is
weekday mornings, and `"*:0/15"` is every 15 minutes. To check one, and see when it is due next,
run `systemd-analyze calendar "Sun 03:00"`.

If the server is off at that time, the command waits for the next one. Set `persistent = true` to
run it at boot instead.

To also run it at other times, call `run`, such as when its configuration changes:

```lua
local index = caravel.core.Timer{
  name = "update-index",
  command = "/usr/local/bin/update-index",
  schedule = "hourly",
}
caravel.core.File{
  path = "/etc/update-index.conf",
  content = "depth = 3\n",
  on_change = index.run,
}
```

`systemctl list-timers` shows what is scheduled, and `journalctl -u clean-cache` what a command
printed.

If you would rather use cron, [`Cron`](../reference/cron.md) takes the same parameters and a cron
schedule. It has no `run` or `persistent`:

```lua
caravel.core.Cron{
  name = "clean-cache",
  command = "find /var/cache/app -type f -mtime +7 -delete",
  schedule = "0 3 * * sun",
}
```

### Filesystems and kernel settings

**Mount a disk**, now and at every boot. Declare the directory first. `blkid` shows the UUID of
each disk:

```lua
caravel.core.File{
  path = "/srv/data",
  ensure = "directory",
}
caravel.core.Mount{
  path = "/srv/data",
  source = "UUID=3e6be9de-8139-11d1-9106-a43f08d823a6",
  type = "ext4",
  options = { "noatime", "nofail" },
}
```

`nofail` lets the server boot when the disk is missing. Without it, it can stop and wait for
someone at the console.

Caravel compares `options` with `/etc/fstab`. The longer list that `mount` shows, such as
`rw,relatime`, is what the system made of them, and is not a difference.

To unmount something and take it out of `/etc/fstab`:

```lua
caravel.core.Mount{
  path = "/srv/old",
  ensure = "absent",
}
```

**Change a kernel setting**, now and after a restart. `sysctl -a` lists them all:

```lua
caravel.core.Sysctl{
  name = "vm.swappiness",
  value = 10,
}
```

## Every declaration manages something

`ensure` has a default, so declaring a file or package creates or installs it if it is
missing. There is no read-only lookup. A bare `Service` is the exception: it changes
nothing unless you set `ensure` or `enable`.

Deleting a declaration does not undo it. Caravel only looks after what is declared, so to
remove something, declare it with `ensure = "absent"`.

You may declare the same thing, such as one file or package, only once in a run. A second
declaration is an error, because two could disagree.

## Handles

A declaration returns a handle describing the resource afterwards, plus `changed`, which
says whether this run changed it. The reference lists each resource's properties:

```lua
local notes = caravel.core.File{ path = "/tmp/notes" }
print(notes.owner, notes.mode, notes.changed)
```

```lua
local nginx = caravel.core.Package{ name = "nginx" }
if nginx.changed then
  print("installed " .. tostring(nginx.version))
end
```

## Metaparameters

The [reference](../reference/file.md) lists each resource's own parameters first, then its
**metaparameters**. These are about how Caravel treats the resource, not what it manages, and
mean the same wherever they appear:

| Name | Accepted by | Description |
|---|---|---|
| `on_change` | every resource | [What to run](reacting.md) if the resource changed |
| `sensitive` | `File`, `FileLine`, `Exec`, `PackageRepo` | Keep the details off the screen and out of reports |

## Commands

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
  cwd = "/srv/app",
  user = "app",
}
```

A command gets a fixed environment, not your shell's. Add variables with `environment`,
and see the [reference](../reference/exec.md) for timeouts, retries and exit codes.
