# File history and undo

A mistake in a manifest can replace or delete a file that somebody wrote by hand, and of which there is no
copy anywhere else. So before Caravel replaces or deletes a file, it keeps the old version on that machine, with
its owner, group and mode. `caravel history` lists what is kept, and `caravel history restore` puts a version back.

## List old versions of a file

```sh
sudo caravel history /etc/ssh/sshd_config
```

```text
2026-12-27 14:02 UTC  e0b153045f8a  0600 root root  3289  /etc/ssh/sshd_config  (replaced at init.cvl:3)
2026-11-03 09:30 UTC  91be7ac0d1f2  0644 root root  3312  /etc/ssh/sshd_config  (replaced at init.cvl:3)
```

The newest is first. Each line describes a file as it was before Caravel changed it, and has:

- the time at which it was replaced or deleted, in the time zone of the machine;
- the first 12 characters of the SHA-256 hash of its content;
- its mode, owner and group;
- its size in bytes;
- its path, without symbolic links among the folders: `/var/run/app.conf` is listed as `/run/app.conf`. You can
  ask for either;
- what happened to it: `replaced`, `deleted`, or `replaced by a restore`, and the file and line of the declaration
  that did it.

Give a folder to see the versions of all files in it, also those that were deleted. Without a path, you see
everything that is kept.

If the same version is replaced again and again, for example because another program keeps putting it back, it is
listed once, with the last time.

`--output json` prints a list of objects, for a program. They have the whole hash as `sha256`, and also:

| Field | What it is |
|---|---|
| `time` | When it was replaced or deleted, RFC 3339 |
| `path`, `size`, `mode`, `owner`, `group` | As in the text |
| `uid`, `gid` | The numbers of the owner and group, which is what a restore uses |
| `how` | `replaced`, `deleted` or `restored` |
| `run` | The `run_id` in the report of the run that did it. Null if it was a restore |
| `manifest` | The manifest of that run. Null if it was a restore |
| `declared` | The file and line of the declaration. Null if it was a restore |

The [report](../reference/report.md) of a run has the hash too: when the content of a file changes, `old` is the
hash of the version that was kept. For a file that was deleted, the report has no hash, so ask for its path here.

The history belongs to the user who runs Caravel. Without `sudo` you see what your own runs have kept, and not what
those of root and the agent have.

## Restore an old version

```sh
sudo caravel history restore e0b153045f8a
```

```text
restored: /etc/ssh/sshd_config (e0b153045f8a, from 2026-12-27 14:02 UTC)
/opt/my-config/init.cvl manages this file, at init.cvl:3, so its next run will undo this
```

This puts back the content, owner, group and mode.

The second line is there if a manifest still decides the content of the file. Then the next run replaces it
again, so correct the manifest too. If the [agent](agent.md) runs on this machine, [pause it](agent.md#pause-the-agent) until you
have. Caravel knows what a manifest manages from the last time that it was applied on this machine. A manifest that you
changed since then, but did not apply yet, can manage more or less than that.

You can give the whole hash, as in a report, or the start of it, of at least four characters. If it is the start of
several hashes, Caravel lists them and restores nothing. If several files had the same content, it lists
those. Name the one that you mean after the hash:

```sh
sudo caravel history restore e0b153045f8a /etc/ssh/sshd_config
```

Good to know:

- If versions differ only in their owner or mode, they have the same hash, and the newest one is restored.
- A file is kept just before it is replaced or deleted. If that then fails, such as on a disk that cannot be written,
  the list has it as `replaced` or `deleted` all the same.
- What is there before the restore is kept first, so you can go back to that as well.
- If the file is already like that version, nothing is changed.
- Services are not reloaded. If one reads the file, reload it yourself.
- If the folder that the file was in is gone, make it first. Caravel does not know what owner and mode it had.
- If there is now a folder or a symbolic link at the path, the restore stops. Move that away first.
- If another user could have put a symbolic link among the folders of the path, the restore stops, as with
  every file that Caravel writes.
- If the file exists, its extended attributes, such as its SELinux label, stay as they are, and so do access control
  lists if the owner stays the same. The old ones are not kept.
- If a run is going on, the restore waits for it to end.

## Files in the history

Every regular file that Caravel replaces or deletes:

- with `File`, whether the new content comes from `content`, `source`, a template or a download;
- in a folder that `File` copies, and everything that `purge` deletes from it, also in folders below it;
- with `FileLine`;
- with resources that write files of their own: `AuthorizedKey`, `PackageRepo`, `Timer`, `Cron`, `Sysctl`, and
  `Mount`, which writes `/etc/fstab`.

Check mode changes nothing, so it keeps nothing.

What is not kept:

- **Files larger than a tenth of the `size` in the settings**, so larger than 100 MB by default. The list
  shows that they were replaced, with `(too large)` in place of the hash.
- **A change of only the owner, group or mode.** The report has the old and the new ones.
- **Symbolic links and empty folders.** If a link is changed, the report has its old target.
- **What `Archive` and `GitRepo` replace or delete.** Get the old version from where it came from. Changes that
  someone made by hand in such a folder are lost.
- **What a command does**, in an `Exec` or in the scripts of a package.
- **What a [module in Rust](modules.md#writing-a-module-in-rust) writes or deletes**, as its own program does that, and
  not Caravel. Modules in Luau use the built-in resources, so what those replace is kept.
- **Home directories** that `User` deletes with `remove_home`.

### Secrets in the history

Files that are `sensitive`, or that hold a decrypted [secret](secrets.md), are kept like all others, in plain text. Only root can
read what is kept, and nothing shows it: not `caravel history`, the output of a run, its report or the server.

So a password that you changed stays on the disk until its version is removed, after 90 days by default. It is also in a backup of
`/var/lib/caravel`. If that must not be, leave `/var/lib/caravel/state/history` out of the backup, or set a shorter `age`.

## Age and size limits of the history

The settings are in `[history]` in `/etc/caravel/config.toml`:

| Setting | Default | What it does |
|---|---|---|
| `age` | `90d` | How long a version is kept |
| `size` | `1GB` | The most disk space that all versions take together |

```sh
sudo caravel config set history.age 30d
sudo caravel config set history.size 1GB
```

A version that is too old is no longer listed, and the next run deletes it.

When the `size` is reached, the oldest versions are deleted until a tenth of it is free. Versions of files that
belonged to other users than root go first. Otherwise a user who can write to a folder that a manifest purges could
fill it with files, and so push out everything else. For the same reason, one run keeps at most `size` of files
of other users, and as much of root's. If it replaces or deletes more, there is a warning with the first file that
is not kept.

Each version counts as 4 kB more than its content, for its place on the disk and in the list.

`size = "0"` turns the history off. The next run then deletes what there is.

## Where the history is stored

In `/var/lib/caravel/state/history` for root, or in `state/history` in your own
[`state_dir`](../reference/config-toml.md). Each content is a file named after its hash, and is there once, even if several
files had it. `index.jsonl` has the list. Only the user who runs Caravel can read the folder.

It stays on this machine: it is not in reports, and is not sent to a server. It is not a backup either, as it is lost
together with the disk.

## When a version cannot be kept

If an old version cannot be stored, for example because the disk is nearly full, the run gives a warning and goes on. It
then keeps nothing for the rest of that run, and what it changes cannot be taken back. The disk counts as nearly full if it has less than 1 GB free, or on a small disk less than 5%:

```text
warning: this run keeps no old versions of files: writing /var/lib/caravel/state/history/index.jsonl: No space left on device (os error 28)
```
