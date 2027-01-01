# Troubleshooting

Caravel stops at the first failure and says which file and line caused it:

```text
applying site.cvl on web1 (Debian 13, caravel 0.9.0)
failed: File /tmp/no/hello at site.cvl:3: parent directory /tmp/no does not exist
1 resource: 0 changed, 1 failed
```

Read the line starting with `failed:`. If the resource is part of a [module](modules.md), the
line after it says which declaration in your own code led there. Fix the cause and apply again:
steps that already succeeded are left alone.

## Quick help

| What you need | What to do |
|---|---|
| The agent puts back what you change by hand | `sudo caravel agent pause --for 2h "reason"` stops that for two hours. See [Pause the agent](agent.md#pause-the-agent) |
| The reason why a run failed | `sudo caravel reports` lists the runs, and `sudo caravel reports <id>` shows the error of one |
| What Caravel changed last night | The same two commands. They only show something, and change nothing |
| An old version of a file | `sudo caravel history /path/of/the/file`. See [File history and undo](history.md) |
| To undo a change that was pushed | `git revert`, as in [Tutorial 8](tutorial-operations.md#step-5-take-back-a-mistake) |
| To turn Caravel off | [Stop or remove the agent](agent.md#stop-or-remove-the-agent). What it has set up stays as it is |
| Somebody broke into a host | [When somebody breaks into a host](secrets.md#when-somebody-breaks-into-a-host) |

## First steps

```sh
cd my-config
caravel lint                         # spelling, syntax and parameters
caravel apply . --check --diff       # what would change
caravel apply . --check --verbose    # every resource, and where it is declared
caravel facts                        # what Caravel knows about this host
```

You can also put `print(...)` anywhere in a manifest to see a value.

## Error messages

| Message | What to do |
|---|---|
| ``unknown field `contnet` `` | A parameter is misspelled. The message lists the ones that exist. |
| `undefined variable 'present'` | Usually missing quotes: write `ensure = "present"`. Otherwise a misspelled name, or a missing `local`. |
| ``a value in this text is nil: `timeout = {nil}` `` | The value between `{ }` in a backtick string is not there. The name may be misspelled, or missing in `data` for this host. Give it a default with `or`. |
| `File has no 'chagned'` | A handle has no property of that name. See the resource's reference page. |
| `there is no module 'apche'` | The name is misspelled, or the module is not in `[dependencies]` in `Caravel.toml`. |
| `motd is v2.0.0 in Caravel.toml but v1.0.0 in Caravel.lock` | Run `caravel module update motd`, and commit `Caravel.lock`. The same goes for a module that is not in `Caravel.lock`. |
| `its agent applies ..., which is not in this project` | `caravel validate` has the facts of a host with another manifest. Correct `manifest` in the `config.toml` of the host, or [leave out hosts of other projects](../server/validate.md) with `--hosts`. |
| `nothing to check: ...` | `caravel validate` found no manifest for a host. Name one, or use `caravel lint`. See the [Organizing a project](projects.md) guide, under [Validate](projects.md#validate). |
| `there is no init.cvl in ...` | A project need not have one. Name the manifest to apply, as in `caravel apply manifests/role/web.cvl`. |
| `Caravel.toml decides which code runs, but belongs to another user` | It is in a folder above your manifest, and anyone could leave one in a shared folder such as `/tmp`. If it is yours, change its owner with `chown`. If not, remove it. |
| `... has no branch new-page` | The branch in `/etc/caravel/config.toml` was deleted, or its name is misspelled. |
| `git fetch failed`, `git ls-remote failed` | A module could not be downloaded. Try `git clone` with the same address, as the same user: Caravel uses that user's keys, but cannot ask for a password. |
| `there is no files/motd in ...` | A relative `source` must be in the project. If something else makes the file, write its whole path. |
| `parent directory ... does not exist` | Declare the directory first, with `ensure = "directory"`. |
| `directory ... is not empty` | `ensure = "absent"` only deletes empty folders. To delete one with everything in it, add [`force = true`](resources.md#files). |
| `... exists and is not from Caravel` | A `Cron`, `Timer` or `Sysctl` would replace or delete a file that something else made, such as a service of the same name. Choose another name, or remove the file with a `File`. |
| `no package named ...` | Check the spelling. Names differ between distributions. `--check` does not refresh the package index, so run `apt update` or `dnf makecache --refresh` first if the package is new. |
| `the package index could not be refreshed` | A repository does not work, or the network is down. Caravel goes on with the index it has. `apt update` or `dnf makecache --refresh` shows more. |
| `... is a virtual package provided by ...` | Use one of the package names it lists. |
| `service "..." is not found` | Declare the package that provides it first, and check the name with `systemctl list-unit-files`. |
| `did not stay running` | The service started, then stopped. Its last log lines follow the message; often its configuration is wrong. |
| `... cannot be reloaded; use restart` | The service has no reload. Use `on_change = web.restart`. |
| `cannot enable ...: its unit file has no [Install] section` | Something else starts this service when it is needed, such as another service. Leave out `enable`. |
| `... goes backward, and most versions of cron never run that` | Write two ranges, such as `22-23,0-6`, or `mon-7` for the whole week. |
| `someone changed files in ...` | A `GitRepo` found edits in its checkout. Undo them with `git checkout`, or set `force = true` to throw them away in every run. |
| `git checkout failed: ... would be overwritten` | A new commit has a file that is there already, and that git does not know. Move yours away. |
| `... is mounted on ..., but /etc/fstab has ...` | Something else was mounted by hand, or the disks have changed places. `findmnt` shows what is there. Unmount it, or correct `source`. |
| `... has no line in /etc/shadow` | The account was made in an unusual way, and its password hash would be readable by every user. Run `pwconv`, which moves passwords to `/etc/shadow`. |
| ``invalid type: integer `644`, expected a string`` | Write `mode` in quotes: `"0644"`. |
| `your key cannot open ..., which is for: ...` | If the list after `which is for` has the name of this host, the host has another key than the project knows, as after it was installed again: [replace the key](secrets.md#replace-the-key-of-a-host). Otherwise, this host or person may not read that secret: see [Access to secrets](secrets.md#access-to-secrets). |
| `no private key: ...` | This machine has no key for secrets. If it is a host, make one with `sudo caravel secrets key create --host`, and [add it to the project](secrets.md#replace-the-key-of-a-host). |
| `... is a secret of ... that was not opened` | Call [`unseal()`](secrets.md#use-a-secret) on what `require` returned, before the line in the message. |
| `... holds a secret, but every user can read it` | A warning. Set [`mode`](secrets.md#secrets-in-output-and-reports) on the declaration: `"0600"`, or `"0644"` if every user may read it. |
| `this is not valid JSON` from `caravel lint`, but not from `caravel apply` | The code decodes a secret, which `lint` [cannot read](secrets.md#secrets-in-json-yaml-and-toml). The same goes for TOML. |
| `getting code from a git address needs git` | Install the package `git` on the host. |
| `every user can change ..., and so what Caravel does` | The agent refuses code that every user can change. The message has the command that takes that right away. New files get it if the `umask` of your shell is `0000`, as in a shell from a plain `docker exec`: see [In a container for practice](installation.md#in-a-container-for-practice). |
| `the agent runs as root, but another user can change ...` | `caravel`, its settings, or a folder that they are in, belongs to another user or can be written by everyone. Move the program to `/usr/local/bin`, with root as its owner. |
| `manifests must end in .cvl` | Rename the file. |
| `waiting: ... is being applied` | Another run is going on, by someone else or by the agent. Yours starts after it. Ctrl+C cancels yours. |
| `another run is waiting; try again later` | Only one run may wait. |
| `this run keeps no old versions of files` | The disk may be full. The run goes on, but its changes [cannot be taken back](history.md). |
| `Permission denied` | Run it as root, with `sudo`. If a service says it in its log although the owner and mode of the file are right, SELinux may have refused it: see [SELinux](selinux.md#find-what-selinux-refused). |
| `... needs SELinux, which is not enabled on this system` | Declare it only where SELinux is on: put it in `if facts.system.selinux ~= "disabled" then`. |
| `this needs semanage; declare the package "policycoreutils-python-utils" first` | A minimal system does not have this program. Declare the package before the first `SelinuxPort` or `SelinuxLabel`. |
| `the policy of this system has no type "..."`, or `no boolean "..."` | The name is misspelled, or it belongs to a package that adds its own rules and is not installed yet. Declare that package first. |
| `there is a rule for 8081/tcp already ... and rules cannot overlap` | Someone made a rule for a part of the range. Remove it with the command in the message, or manage the same ports as it does. |
| `... is a link, and SELinux goes by the real path` | Declare the path that the message names. |

## Warnings about facts

A warning means that a fact could not be read, or that a file with
[custom facts](facts.md#custom-facts) was skipped:

```text
warning: fact /etc/caravel/facts.d/role.yaml: skipped, /etc/caravel/facts.d/role.yaml is writable by other users
```

`chmod 644` fixes this one. The run goes on, and stops only if your code uses a built-in
section that is missing. A custom fact that was skipped reads as `nil`, so do not ignore the
warning. To see only what is wrong with one fact, ask for it, as in `caravel facts role`.

## A resource changes on every run

- An `Exec` without a guard always runs: add `creates`, `unless` or `onlyif`.
- Something else may be changing the file back, such as another tool, the program that
  owns it, or a second declaration of the same file in your code. `--check --diff` shows what differs.

## A service did not restart after a change

Caravel remembers a reload or restart that a failed run did not get to, and does it in the next run, but only
one from `reload_if`, `restart_if` or `on_change`. If you use `if conf.changed`, use one of those instead, or reload the
service by hand:

```sh
sudo systemctl reload nginx
```

## Get back a file that was replaced or deleted

`sudo caravel history /path/of/the/file` shows the old versions, and `sudo caravel history restore HASH`
puts one back. See [File history and undo](history.md).

## The agent does nothing

`caravel agent status` says why: it is not running, has no manifest, is paused, or its settings hold
a mistake. If a run could not begin, it says why. For one that failed later, `sudo caravel reports` has the reason.

If `caravel agent install` says that the agent did not start, and that SELinux may not let systemd start
the program, `caravel` is in a folder that SELinux does not expect services in, such as a home folder.
`sudo mv caravel /usr/local/bin/`, and run `sudo /usr/local/bin/caravel agent install`.
