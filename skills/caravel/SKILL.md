---
name: caravel
description: Write, check and debug Caravel configuration management manifests (.cvl files) and read Caravel run reports. Use when a task involves `caravel apply`, a .cvl file, or configuring a Linux host with Caravel.
---

# Caravel

Caravel configures a Linux host from a manifest: a Luau script with the `.cvl`
extension. Resources run immediately, top to bottom, and the first failure stops the run.

## Workflow

1. Write the manifest.
2. Preview it: `caravel apply site.cvl --check --diff`. Nothing is changed.
3. Apply only when the user asks for it: `sudo caravel apply site.cvl --report run.json`.
4. Run it again. A well-written manifest reports 0 changed the second time.

A run prints one line for each resource that changed, then a summary:

```text
changed: File /etc/motd (content, mode 0600 -> 0644)
failed: Service nginx at init.cvl:9: service "nginx" is not found
3 resources: 1 unchanged, 1 changed, 1 failed in 1.2 s
```

`--verbose` also lists what is unchanged, and where everything is declared. To read the result
with a program, use `--output json`; see "Run reports".

Also useful: `caravel facts [name]` shows what `facts` holds on a host, and `caravel
validate` checks the project you are in, without looking at the system. Name the manifests
that are not `init.cvl`, as in `caravel validate hosts/*.cvl`. It uses this machine's facts;
give `--facts web1.json` (from `caravel facts --output json` on web1) to check as another
host, or `--no-run` for only syntax and secrets.

A host can have an agent, which applies the manifest set in `/etc/caravel/config.toml` every 30
minutes. `caravel agent status` shows what it does. It undoes changes made by hand, so change the
code instead, or have the user pause it: `sudo caravel agent pause --for 2h "reason"`.

Never apply a manifest to a machine just to test it; use `--check`. `onlyif` and
`unless` commands do run during `--check`, so they must not change anything.

## Language rules

- Luau, not PUC Lua. There is no `io` library or `os.execute`.
- `require` loads other manifests; see "Caravel directories".
- `ensure` values are strings: `ensure = "present"`. A bare `present` is an error.
- Reading an undefined variable is an error.
- Unknown resource fields are errors. So is reading a property a resource or `facts`
  does not have (`conf.chagned`).
- `mode` is an octal string: `mode = "0644"`.
- Declaring the same thing twice, such as one file or package, is an error, even with identical
  settings. Each name in a Package `names` list counts.
- Every declaration **manages** its resource. `File{path = p}` creates `p` if missing.
  There is no read-only lookup, so do not declare something just to inspect it.
- In `--check`, something missing (a parent directory, user, source, package or unit) is
  an error unless an earlier step would change, in which case it reports "would change".

## Caravel directories

A directory can hold code split over several files:

```text
my-config/
  Caravel.toml        marks the project; it may be empty
  init.cvl            what `caravel apply .` runs; optional
  hosts/db1.cvl       caravel apply hosts/db1.cvl
  manifests/role/web.cvl       only requires profiles
  manifests/profile/nginx.cvl  resources; require("manifests/profile/nginx")
  files/motd          source = "files/motd"
  templates/app.tmpl  template = "templates/app.tmpl"; not in files/, which is copied as is
```

```sh
caravel apply ./my-config --check
```

The folder with `Caravel.toml` is the **base**: every path starts there, also in manifests further
down, such as `hosts/db1.cvl`. `caravel init` makes a project, and `caravel init --module motd` a
module in a repository of its own.

`Caravel.toml` accepts only these keys, and the `[secrets]` tables described in "Data and
secrets":

```toml
manifest = "init.cvl"    # what `caravel apply .` runs, if not init.cvl
caravel = ">=0.2"        # Caravel versions that can run this code

[dependencies]           # see "Modules"
apache = { path = "modules/apache" }
motd = { git = "https://github.com/example/caravel-motd", tag = "v1.0.0" }
```

`require(name)` loads `name.cvl` or `name/init.cvl` from the base, wherever the calling
file is. It runs the file once and returns what the file returned, so a file can return a
table or function. Nothing outside the base can be required, and cycles are errors.

For several hosts, use roles and profiles, unless the project does it another way. All resources go in
profiles, one per technology, which read their own values with `require("data/...")` and require the
profiles they need. A role only has `require` lines, and each host has one role. A profile returns
the handles others need, as in `return { nginx = nginx }` for `on_change = web.nginx.reload`.
Apply a role with `caravel apply manifests/role/web.cvl`, and check all with
`caravel validate manifests/role/*.cvl`. No `init.cvl` is needed.

A relative `source` or `template` also resolves from the base, not from the file that uses it.

A manifest with no `Caravel.toml` in its folder or one above uses its own folder as its base.

## Modules

With the `[dependencies]` above, the file `modules/apache/VirtualHost.cvl` is a resource,
`caravel.apache.VirtualHost{ ... }`, with no `require`. `caravel module docs apache` prints its
parameters, and `caravel module build apache` writes them to the module's `docs` folder, to commit
with it.

A module from git has one of `tag`, `branch` or `rev` (a full commit), and `dir` if it is not at the
top of its repository. `caravel module add <address> --tag v1.0.0` adds one. `Caravel.lock` holds the
commit: do not edit it. After changing a version, run `caravel module update motd`. Modules run as
root, so do not add one that the user did not ask for.

A repository that is itself a module has `[module]` with its `name` in `Caravel.toml`, and its files
beside it.

To write one, run `caravel module new-resource apache.VirtualHost` in the project and change the
example. The file has `export type Params = { ... }` (with `---` comments, which are its
documentation), optionally `export type Returns = { ... }`, and ends with `return function(p:
Params) ... end`, which declares other resources. In it, `source`, `template` and `require`
start at the module's folder; a parameter of type `Path` starts at the user's project.
`on_change` and `changed` are there without being declared.

## Templates

For a config file with loops or conditions, use `File{ path = ..., template =
"templates/x.tmpl", vars = { ... } }` (instead of `content` or `source`). In the template,
`<%= value %>` inserts, `<% code %>` runs Luau, `<%# %>` comments. It sees only `vars`,
`facts`, basic Luau and `to_json`; an undefined name or a `nil` value is an error.

## Data and secrets

Data is plain Lua: a file that returns a table, loaded with `require`, chosen with facts.

Secrets are encrypted per value (`caravel.secret("...")`, a normal string at run time) or
per file (a `File` `source` ending in `.age`). `data/<hostname>.cvl` and
`data/<hostname>/` are readable by that host and the admins in `[secrets.admins]`; other
secret files are listed in `[secrets.shared]` in `Caravel.toml`, with their hosts, such as
`["web1", "db*"]`.

- Never write a plaintext secret into the repository, and never decrypt one to show it
  unless the user asks.
- To add a value: `caravel secrets encrypt --for data/web1.cvl` and put the printed string
  inside `caravel.secret( )`, or ask the user to run `caravel secrets edit data/web1.cvl`. If the
  user has already written `caravel.encrypt("...")` in files, `caravel secrets encrypt` encrypts
  them all.
- After changing keys or lists, the user runs `caravel secrets sync`; it grants access, so
  do not run it with `--yes` yourself.
- `caravel validate` reports values left unencrypted and a stale `secrets.lock`.
- Do not edit `secrets.lock`. After a merge conflict, delete it; the user then runs `sync`.
- A value only opens in the file it was encrypted for: do not copy or move
  `caravel.secret(...)` strings between files, or rename files that hold them.

## Reacting to changes

Every resource accepts `on_change`: a function, or a list of functions, run **once each
at the end of the run** if that resource changed. Service handles provide `restart` and
`reload`, and Exec handles provide `run`:

```lua
local web = caravel.core.Service{
  name = "nginx",
  ensure = "running",
}

caravel.core.File{
  path = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
  on_change = web.reload,
}

caravel.core.File{
  path = "/etc/nginx/conf.d/a.conf",
  source = "a.conf",
  on_change = web.reload,
}
```

- `web.reload` is queued, not called: write no parentheses. Ten files reload once.
- A queued restart replaces a queued reload of the same service.
- If the run fails, queued functions are not run and are reported as `skipped`. The next
  run sees no change, so reload by hand.
- Calling `web.restart()` or `web.reload()` runs immediately, every time it is called.
- Neither ever starts a stopped service; `ensure = "running"` does that.
- For a command that should only run after a change, declare the `Exec` with `manual = true`
  and give its `run` to `on_change`. Calling a method that changes something also triggers
  that resource's own `on_change`, so file, build and restart can be chained.

A Service can also decide at declaration time, from a list of **booleans**:
`reload_if = {a.changed, b.changed}` or `restart_if = {...}`. It acts if any is true,
and does nothing more if this declaration is what started the service.

## Resources

Each call returns a handle with the resource's properties after the run (current ones
in `--check`), plus `changed`.

<!-- BEGIN GENERATED: cargo run --example gendocs -->
### caravel.core.File

A file, directory or symbolic link.

A relative `source` or `template` starts at the base: the project's top directory, or
the folder a single manifest is in. With none of `content`, `source` and `template`, an
existing file keeps its content and a missing one is created empty.

Parent directories are not created: declare them first. `"absent"` removes only
empty directories. A symlink is never written through: declare its target. A link
does not replace a file or directory; remove that first. Changing the owner or group
clears setuid and setgid unless `mode` sets them.

Symlinks among the directories of `path` are followed only if no other user could have
made them, so `/var/run` works but a link in someone's home directory is an error.

With `ensure = "directory"` and a `source` folder, the folder is copied with all its
files, directories and links. `owner`, `group` and `mode` apply to all of it. Other
files in the directory are left alone unless `purge` is set.

#### Examples

```lua
caravel.core.File{
  path = "/etc/sudoers.d/ops",
  content = "%ops ALL=(ALL) ALL\n",
  mode = "0440",
  validate = "visudo -cf %s",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path. |
| `ensure` | "present", "absent", "directory", "link" | What should be at the path. Defaults to `"present"`, a regular file. |
| `content` | string | Text of the file. Only one of `content`, `source` and `template`. |
| `source` | string | File to copy the content from, such as `"files/motd"`. A source ending in `.age` is decrypted, and the file is then treated as `sensitive`. With `ensure = "directory"`, a folder to copy with everything in it. |
| `template` | string | Template to build the content from, such as `"templates/app.conf.tmpl"`. |
| `vars` | table | Values the template can use, by name. |
| `owner` | string | User name. |
| `group` | string | Group name. |
| `mode` | string | Octal string such as `"0644"`. New files default to `"0644"`, or `"0600"` if they hold a decrypted secret, and directories to `"0755"`. When copying a folder this is the mode of the files; directories can also be entered by whoever can read them, so `"0640"` gives them `"0750"`. |
| `target` | string | Where a link points. Required with `ensure = "link"`. |
| `validate` | string | Command that must succeed before new content is put in place. `%s` is the file to check; do not quote it. Not run in check mode. |
| `replace` | boolean | `false` writes the content only when the file does not exist. |
| `purge` | boolean | When copying a folder, delete whatever is in the directory but not in `source`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Show no diff, and record no content hashes in the report. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalised path. |
| `ensure` | string | `"present"`, `"directory"`, `"link"`, `"special"` or `"absent"`. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `owner` | string | Owning user. |
| `group` | string | Owning group. |
| `mode` | string | Octal mode such as `"0644"`. |
| `size` | number | Size in bytes; files only. |
| `sha256` | string | SHA-256 of the content; files up to 1 MiB. |
| `content` | string | The content of a text file up to 1 MiB. |
| `target` | string | Where a symbolic link points. |

### caravel.core.FileLine

One line in a file, leaving the rest alone.

Without `match`, the line is added at the end unless the file has it. With `match`, the
line that matches is replaced, and the line is added at the end if none does. If several
different lines match, the run stops, as it cannot tell which one is meant.

`before` and `after` choose another place to add it. They do not move a line that is
already there.

The file must exist. Its owner, mode and line endings are kept. Do not also set the
content of the same file with `File`: each would undo the other.

#### Examples

```lua
caravel.core.FileLine{
  path = "/etc/ssh/sshd_config",
  line = "PermitRootLogin no",
  match = "^#?PermitRootLogin",
  before = "^Match",
  validate = "sshd -t -f %s",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the file. |
| `line` | string | The whole line, without a line ending. Required, except that with `ensure = "absent"` there can be a `match` instead. |
| `match` | string | Regular expression for the line to replace. It must also match `line`, so that the next run finds it again. It can match any part of a line unless it has `^` or `$`. |
| `before` | string | Regular expression. If the line has to be added, put it above the first line that this matches, or at the end if there is none. |
| `after` | string | Regular expression. If the line has to be added, put it below the last line that this matches, or at the end if there is none. Only one of `before` and `after`. |
| `ensure` | "present", "absent" | Whether the line should be there. Defaults to `"present"`. `"absent"` removes every copy. |
| `validate` | string | Command that must succeed before the file is replaced. `%s` is the file to check; do not quote it. Not run in check mode. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Keep the line off the screen and out of reports, and show no diff. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalised path. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

### caravel.core.Exec

A command, run with `/bin/sh -c`.

It runs every time unless a guard skips it, so add a guard or trigger it from
another resource's `on_change`. The environment is not inherited: the command gets a
fixed `PATH`, `HOME`, `LANG` and `LC_ALL`, plus `environment`. Put secrets there,
not in `command`.

With `manual = true` it only runs when its `run` method is called, such as from another
resource's `on_change`.

A guard that exits 126 or 127 (not executable, not found) fails the run. On Debian
and Ubuntu `command -v` exits 127 for a missing tool, so test for a tool with
`onlyif = "command -v x >/dev/null || exit 1"`. The shell has no `pipefail`.

#### Examples

```lua
caravel.core.Exec{
  name = "initialise database",
  command = "initdb -D /var/lib/db",
  creates = "/var/lib/db/PG_VERSION",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `command` | string | **Required.** The shell command. |
| `name` | string | Shown in output and reports instead of the command. |
| `manual` | boolean | Do not run where it is declared, only when `run` is called. |
| `creates` | string | Skip if this absolute path exists. |
| `unless` | string | Skip if this command succeeds. Runs in check mode too, so it must not change anything. |
| `onlyif` | string | Skip unless this command succeeds. Runs in check mode too. |
| `cwd` | string | Absolute working directory for the command and its guards; `/` if omitted. |
| `user` | string | Run the command and its guards as this user, with their groups, `HOME`, `USER` and `LOGNAME`. Needs root, and Linux. The default is the user running Caravel. |
| `environment` | table of strings | Extra environment variables. |
| `returns` | list of numbers | Exit codes that count as success. Default `{0}`. |
| `timeout` | number | Seconds allowed per attempt, for the command and each guard. Default 300; 0 disables. |
| `tries` | number | Total attempts. Default 1. |
| `delay` | number | Seconds between attempts. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Keep the command and its output off the screen and out of reports. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `command` | string | The command as declared. |
| `changed` | boolean | Whether it ran, or in check mode would run. |
| `exit_code` | number | Exit code; `nil` if it did not run. |
| `stdout` | string | First 1 MiB of standard output; `nil` if it did not run. |
| `stderr` | string | First 1 MiB of standard error; `nil` if it did not run. |

#### Methods

| Method | Description |
|---|---|
| `run()` | Run the command now, unless a guard skips it; as an `on_change` value, at the end of the run. Every call runs it again. |

### caravel.core.Package

Packages managed with apt or dnf.

Names must be real packages; a virtual name is an error that lists the providers.
Installing or removing can remove other packages, as the native tool decides. Removing
with apt leaves configuration files behind. A held package that would change is an
error.

#### Examples

```lua
caravel.core.Package{
  names = {"curl", "jq"},
  refresh = true,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | One package. Set exactly one of `name` and `names`. |
| `names` | list of strings | Several packages, installed or removed together. |
| `ensure` | "present", "absent", "latest" | Defaults to `"present"`: installed, at any version. `"latest"` also upgrades it whenever a newer version is available. |
| `version` | string | Exact version, or a prefix such as `"1.26.*"`. Needs a single `name`. May downgrade. |
| `refresh` | boolean | Refresh the package index first, when something is missing or `ensure` is `"latest"`. Never in check mode. Not accepted with `"absent"`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `ensure` | string | `"present"` if all are installed, otherwise `"absent"`. |
| `changed` | boolean | Whether anything changed, or in check mode would change. |
| `name` | string | The package, when declared with `name`. |
| `names` | list of strings | The packages, when declared with `names`. |
| `version` | string | Installed version, when declared with `name`. |
| `versions` | table of strings | Installed versions by package, when declared with `names`. |

### caravel.core.PackageRepo

A repository for apt or dnf to install packages from.

When it changes, the index of this repository is refreshed, so that a `Package` declared
next can use it. If that fails, the repository is put back as it was.

Packages must be signed, by the key in `key`. A key from a URL is trusted as it is found
when it is first downloaded, unless `key_fingerprint` says which key it must be. It is
not downloaded again until `key` or `key_fingerprint` changes.

On RHEL, every key that dnf has used is trusted for packages from any repository, and
stays trusted after the repository is removed. `rpm -q gpg-pubkey` lists them and
`rpm -e` removes one.

On Debian and Ubuntu this writes `/etc/apt/sources.list.d/<name>.sources` and
`/etc/apt/keyrings/<name>.gpg`. On RHEL it writes `/etc/yum.repos.d/<name>.repo` and
`/etc/pki/rpm-gpg/RPM-GPG-KEY-<name>`.

#### Examples

```lua
if facts.os.family == "debian" then
  caravel.core.PackageRepo{
    name = "docker",
    url = "https://download.docker.com/linux/debian",
    suites = { "trixie" },
    components = { "stable" },
    key = "https://download.docker.com/linux/debian/gpg",
  }
else
  caravel.core.PackageRepo{
    name = "docker",
    url = "https://download.docker.com/linux/rhel/$releasever/$basearch/stable",
    key = "https://download.docker.com/linux/rhel/gpg",
  }
end
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Short name, used for the files and as the ID in dnf. |
| `ensure` | "present", "absent" | Whether the repository should be there. Defaults to `"present"`. `"absent"` also removes the key file, but no packages. |
| `url` | string | Address of the repository. For dnf it can hold variables such as `$releasever`. Required unless `ensure = "absent"`. |
| `key` | string | Public key that signs the packages: a file in the project, such as `"files/docker.asc"`, or an `https://` address. Required unless `unsigned` is set. |
| `key_fingerprint` | string or list of strings | Full fingerprint of the key, as its owner publishes it and `gpg --show-keys` prints it. The run fails if `key` holds any other key. A list allows several, for a file that holds more than one. |
| `unsigned` | boolean | Accept packages that are not signed. Whoever controls the server, or the network if `url` is not `https`, can then run anything as root. If the repository does have a signature, apt still wants its key. |
| `suites` | list of strings | apt only, and required there: releases to use, such as `{"trixie"}`. For a repository without releases, the directory the packages are in, ending in `/`. |
| `components` | list of strings | apt only: parts of the release to use, such as `{"stable"}`. Required unless the suite ends in `/`. |
| `owner` | string | User who owns the files. Defaults to `"root"`. |
| `group` | string | Group of the files. Left alone if not set. |
| `mode` | string | Octal mode of the files. Defaults to `"0644"`, or `"0600"` for the repository's file when it is `sensitive`. On Debian and Ubuntu, apt must be able to read the key as a user of its own. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Show no diff, and record no content hashes in the report. For a `url` with a password. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `path` | string | The file that describes the repository. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

### caravel.core.Archive

A folder with the contents of an archive, such as software that is not in a package.

The folder belongs to the archive. **When any parameter changes, the whole folder is
replaced**, along with anything that was added to it, so keep configuration and data
elsewhere. A folder that already holds something else is an error. The new version is
unpacked beside the old one first, so if that fails, the old one stays.

Caravel notes in `.caravel-archive`, inside the folder, which archive it came from. It does
not notice when someone edits the files.

It unpacks what `tar` can, and `.zip` files if `unzip` is installed. Files are never setuid,
or writable by other users than their owner.

#### Examples

```lua
caravel.core.Archive{
  path = "/opt/node",
  source = "https://nodejs.org/dist/v24.0.0/node-v24.0.0-linux-x64.tar.xz",
  strip = 1,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the folder. The one it is in must exist. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. `"absent"` deletes the folder with everything in it. |
| `source` | string | The archive: an address, or a file in the project such as `"files/app.tar.gz"`. An `http://` address needs `sha256`. Required unless `ensure = "absent"`. |
| `sha256` | string | SHA-256 of the archive. Anything else is refused. Without it, Caravel trusts what the server sends, and downloads again only when `source` changes. So an address that always has the latest version is downloaded once. |
| `strip` | number | How many folders to leave out at the top. Many archives hold a single folder, such as `app-1.2/`: `1` unpacks what is in it. Defaults to `0`. |
| `owner` | string | Owner of the folder and everything in it. Defaults to the user running Caravel. |
| `group` | string | Group of the folder and everything in it. Defaults to that of the user running Caravel. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalised path. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `source` | string | Where the archive in the folder came from; `nil` if there is none. |
| `sha256` | string | SHA-256 of that archive. |

### caravel.core.GitRepo

A checkout of a git repository, kept at a branch, tag or commit.

With a branch, every run asks the server for the latest commit and moves to it. A tag or
commit stays where it is, without asking again. Check mode asks too, but downloads nothing.

If someone changed files that are in git, or made commits that are not on the server, the
run stops and says so, unless `force` is set. Files that git does not know are left alone.

Git runs as `owner`, with that user's SSH keys and settings. It cannot ask for a password,
or whether to trust a new server, so put the server in `known_hosts` first. Every user can
see the address, so one that holds a secret is an error.

#### Examples

```lua
caravel.core.GitRepo{
  path = "/srv/app",
  source = "https://github.com/example/app.git",
  ref = "v1.4.0",
  owner = "app",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the checkout. The folder it is in must exist. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. `"absent"` deletes the folder with everything in it. |
| `source` | string | Address of the repository, such as `"https://github.com/example/app.git"` or `"git@github.com:example/app.git"`. One that is not encrypted, such as `http://`, needs a full commit as `ref`. Required unless `ensure = "absent"`. |
| `ref` | string | Branch, tag or full commit. If a branch and a tag share the name, the tag is used. Defaults to the main branch of the repository. |
| `ssh_key` | string | Absolute path of the private SSH key to use, such as a deploy key. `owner` must be able to read it, and nobody else. Defaults to the keys of that user. |
| `shallow` | boolean | Download only the latest commit, without its history. Faster for a large repository, but `git log` and `git describe` then have little to go by. It does not shorten the history of a checkout that has it. |
| `submodules` | boolean | Also check out the submodules, and theirs. They come from the addresses in the repository. |
| `force` | boolean | Throw away changes made in the checkout, and commits that are not on the server. |
| `owner` | string | User that owns the checkout and runs git. Defaults to the user running Caravel. Changing it later is an error: remove the checkout first. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalised path. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `commit` | string | The commit that is checked out; `nil` if there is none. |

### caravel.core.Service

A systemd service. Nothing is enforced unless a setting asks for it.

After starting, restarting or reloading, the service must still be running a second
later. An edited unit file is reloaded (`daemon-reload`) first. Neither restart nor
reload ever starts a stopped service.

#### Examples

```lua
local web = caravel.core.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
}

caravel.core.File{
  path = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; }\n",
  on_change = web.reload,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** The unit, such as `"nginx"`. For a template unit name an instance, such as `"getty@tty2"`. |
| `ensure` | "running", "stopped" | `"running"` or `"stopped"`. Left alone if omitted. |
| `enable` | boolean | Start at boot. Left alone if omitted. |
| `reload_if` | list of booleans | Reload if any is true, unless this declaration is what starts the service. |
| `restart_if` | list of booleans | Restart if any is true. Wins over `reload_if`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `ensure` | string | `"running"` or `"stopped"`; `nil` if the unit does not exist. |
| `enable` | boolean | Whether it starts at boot. |
| `masked` | boolean | Whether the unit is masked. |
| `pid` | number | Process ID of the main process, if running. |
| `description` | string | The unit's description. |

#### Methods

| Method | Description |
|---|---|
| `restart()` | Restart now; as an `on_change` value, at the end of the run. |
| `reload()` | Reload now; as an `on_change` value, at the end of the run. |

### caravel.core.Timer

A command that systemd runs on a schedule.

This writes `/etc/systemd/system/<name>.timer` and `<name>.service`. The command runs with
`/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. What it prints goes to the
journal: `journalctl -u <name>`. `systemctl list-timers` shows when it runs next.

It starts within a minute of the scheduled time. If it is still running when it is due
again, that turn is skipped.

Every user of the system can read the command, so one that holds a secret is an error. Put
the secret in a `File` that the command reads.

#### Examples

```lua
caravel.core.Timer{
  name = "backup",
  command = "/usr/local/bin/backup --all",
  schedule = "Mon..Fri 02:30",
  user = "backup",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Short name, used for the units. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. `"absent"` does not stop a command that is already running. |
| `command` | string | The shell command. Required unless `ensure = "absent"`. |
| `schedule` | string | When to run, as in systemd's `OnCalendar`: `"daily"`, `"Mon..Fri 02:30"` or `"*:0/15"` for every 15 minutes. `systemd-analyze calendar "<schedule>"` explains one. Required unless `ensure = "absent"`. |
| `user` | string | User to run the command as. Defaults to `"root"`. |
| `persistent` | boolean | Run at the next boot if the system was off at the scheduled time. |
| `owner` | string | User who owns the unit files. Defaults to `"root"`. |
| `group` | string | Group of the unit files. Left alone if not set. |
| `mode` | string | Octal mode of the unit files. Defaults to `"0644"`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `ensure` | string | `"present"` or `"absent"`. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

#### Methods

| Method | Description |
|---|---|
| `run()` | Run the command now and wait for it to finish, however long that takes; as an `on_change` value, at the end of the run. If it fails, so does the run. |

### caravel.core.Cron

A command that cron runs on a schedule.

This writes `/etc/cron.d/<name>`, so it does not show in `crontab -l`. The command runs with
`/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. cron emails what it prints to that
user, or drops it if the system cannot send email. [`Timer`](timer.md) keeps it in the
journal instead, and can be run at any time.

cron must be installed and running. The package is `cron` on Debian and Ubuntu, and
`cronie` on RHEL, where the service is `crond`.

The command is one line. Every user of the system can see it while it runs, so one that holds
a secret is an error. For anything longer or secret, run a script that a `File` puts in
place. On Debian and Ubuntu, a command over 990 bytes or with `\\` in it is an error too, as
their cron would ignore or change it.

#### Examples

```lua
caravel.core.Cron{
  name = "clean-cache",
  command = "find /var/cache/app -type f -mtime +7 -delete",
  schedule = "0 3 * * sun",
  user = "app",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Short name, used for the file: letters, digits, `-` and `_`, as cron ignores others. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. |
| `command` | string | The shell command. `%` needs no backslash, unlike in a crontab. Required unless `ensure = "absent"`. |
| `schedule` | string | When to run: minute, hour, day of the month, month and day of the week, such as `"*/15 * * * *"` for every 15 minutes. Or one of `"@hourly"`, `"@daily"`, `"@weekly"`, `"@monthly"`, `"@yearly"` and `"@reboot"`. If both days are set, it runs on either. Anything else the installed cron understands works too, but cron only logs a schedule that it does not. Required unless `ensure = "absent"`. |
| `user` | string | User to run the command as. Defaults to `"root"`. |
| `group` | string | Group of the file. Left alone if not set. The owner is always root, as cron ignores files of others. |
| `mode` | string | Octal mode of the file. Defaults to `"0644"`. cron ignores a file that others can write or that is executable, so those are errors. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `path` | string | The file that holds the job. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

### caravel.core.Mount

A filesystem mounted on a directory, and its line in `/etc/fstab`.

The directory must exist: declare a `File` for it first. A new filesystem is mounted before
its line is written, so that a wrong one does not stop the system from booting. Add the
option `nofail` for one that the system can boot without.

Only `/etc/fstab` is compared with `options`, not the longer list that `mount` shows. When
they change, the filesystem is remounted. When `source` or `type` changes it is unmounted
first, which fails if something is using it.

Every user can read `/etc/fstab`, so a secret here is an error. For a Windows share, use
the option `credentials=` with the path of a `File`.

#### Examples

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

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the directory to mount on. |
| `ensure` | "mounted", "unmounted", "absent" | `"mounted"`, the default, is mounted now and at boot. `"unmounted"` is only listed in `/etc/fstab`; add the option `noauto` to keep it unmounted at boot. `"absent"` is neither. |
| `source` | string | What to mount, such as `"UUID=..."`, `"/dev/sdb1"` or `"server:/export"`. Required unless `ensure = "absent"`. |
| `type` | string | Type of filesystem, such as `"ext4"`, `"xfs"` or `"nfs"`. Required unless `ensure = "absent"`. |
| `options` | list of strings | Mount options. If not set, an existing line keeps its own and a new one gets `defaults`. |
| `pass` | number | When to check the filesystem at boot: `1` for the root, `2` for others, `0` for never. If not set, an existing line keeps its own and a new one gets `0`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalised path. |
| `mounted` | boolean | Whether something is mounted there. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `source` | string | What is mounted, as in `/etc/fstab`; `nil` if it is not listed. |
| `type` | string | Type of filesystem, as in `/etc/fstab`. |
| `options` | string | The options, as in `/etc/fstab`, with commas between them. |

### caravel.core.Sysctl

A kernel setting, now and after a restart.

This sets the value and writes `/etc/sysctl.d/<name>.conf`, which sets it again at boot.
`sysctl -a` lists the settings there are. One that belongs to a kernel module only exists
while that module is loaded.

#### Examples

```lua
caravel.core.Sysctl{
  name = "net.ipv4.ip_forward",
  value = 1,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Name of the setting, such as `"vm.swappiness"`. If a part of it has a dot, use slashes between the parts, as in `"net/ipv4/conf/eth0.100/forwarding"`. |
| `ensure` | "present", "absent" | Whether Caravel should set it. Defaults to `"present"`. `"absent"` removes the file; the value stays until the next restart, as the kernel does not say what the default was. |
| `value` | string or number | The value, such as `10` or `"1024 65000"`. Required unless `ensure = "absent"`. |
| `owner` | string | Owner of the file. Left alone if not set. |
| `group` | string | Group of the file. Left alone if not set. |
| `mode` | string | Octal mode of the file. A new one gets `"0644"`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name, with dots between its parts. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `value` | string | The value it has now; `nil` if it cannot be read. |

### caravel.core.Group

A local group.

#### Examples

```lua
caravel.core.Group{
  name = "deploy",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Group name. |
| `ensure` | "present", "absent" | Whether the group should exist. Defaults to `"present"`. |
| `gid` | number | Numeric ID. Changing it does not change the files the group already owns. |
| `system` | boolean | Pick the ID from the range for system groups. Only used when creating it. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `ensure` | string | `"present"` or `"absent"`. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `gid` | number | Numeric ID. |
| `members` | list of strings | Users who are members, leaving out those whose primary group it is. |

### caravel.core.User

A local user.

What is left out is not changed on an existing user, and is the system's default on a
new one. Without `password` a new user cannot log in with one.

If a group with the user's name exists it becomes the primary group; otherwise the
system's own rule applies, which is to create one.

#### Examples

```lua
caravel.core.User{
  name = "ann",
  comment = "Ann Example",
  shell = "/bin/bash",
  groups = { "adm" },
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Login name. |
| `ensure` | "present", "absent" | Whether the user should exist. Defaults to `"present"`. Removing one who is logged in or has programs running fails. |
| `uid` | number | Numeric ID. Changing it also changes the owner of the files in the home directory, but not of any elsewhere. |
| `group` | string | Primary group, by name. It must exist. |
| `groups` | list of strings | Other groups the user must be in, by name. They must exist. Groups that are not listed are kept, unless `exact_groups` is set. |
| `exact_groups` | boolean | Remove the user from groups that are not in `groups`. |
| `comment` | string | Full name or description. |
| `home` | string | Home directory. Changing it does not move the files. |
| `shell` | string | Login shell, such as `"/bin/bash"`. It must exist. |
| `password` | string | Hash of the password, such as from `openssl passwd -6`, never the password itself. `"!"` stops logins with a password. A hash can be guessed at by whoever reads it, so encrypt it with `caravel secrets`. It is not shown on screen or in reports. |
| `system` | boolean | Pick the ID from the range for system users, meant for services. Only used when creating the user. |
| `create_home` | boolean | Whether to create the home directory with a new user. Defaults to `true`, or `false` with `system`. |
| `remove_home` | boolean | With `ensure = "absent"`, delete the home directory and mail too. They are kept otherwise. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `ensure` | string | `"present"` or `"absent"`. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `uid` | number | Numeric ID. |
| `group` | string | Primary group. |
| `groups` | list of strings | Other local groups the user is in. |
| `comment` | string | Full name or description. |
| `home` | string | Home directory. |
| `shell` | string | Login shell. |

### caravel.core.AuthorizedKey

SSH public keys that may log in as a user.

Keys go in the user's own `~/.ssh/authorized_keys`, which is created if needed, along
with `~/.ssh`. Set `path` to keep them elsewhere, which sshd must be told about with
`AuthorizedKeysFile`. The file belongs to the user, who can change it, unless `owner`
says otherwise: with `owner = "root"` and a directory of root's, only root can.

Keys that are not declared are left alone unless `exact` is set. A declared key replaces
a line with the same key but other options or another comment.

#### Examples

```lua
caravel.core.AuthorizedKey{
  user = "ann",
  path = "/etc/ssh/keys/ann",
  owner = "root",
  key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g ann@laptop",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `user` | string | **Required.** User the keys log in as. Must exist, except to remove keys. |
| `key` | string | The key, as in a `.pub` file. Options such as `from="10.0.0.0/8"` can come first. Exactly one of `key` and `keys`. |
| `keys` | list of strings | Several keys. |
| `path` | string | Absolute path of the file, instead of the one in the user's home directory. Its directory must exist. |
| `owner` | string | User who owns the file, and so can change it. Defaults to `user`. |
| `group` | string | Group of the file. Defaults to the user's own group, and is left alone if someone else is the `owner`. |
| `mode` | string | Octal mode of the file. Defaults to `"0600"`, or to `"0644"` if someone else is the `owner`, as sshd reads the file as `user`, who must be able to. |
| `ensure` | "present", "absent" | Whether the keys may log in. Defaults to `"present"`. |
| `exact` | boolean | Remove every key that is not listed here. All keys in the file must then be in this one declaration. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `user` | string | The user as declared. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `path` | string | The file that holds the keys; `nil` if the user does not exist and no path is set. |

<!-- END GENERATED -->

## Facts

The global `facts` holds system information, for example `facts.os.id` (`"debian"`,
`"ubuntu"`, `"rhel"`, `"rocky"`), `facts.os.family` (`"debian"`, `"redhat"`),
`facts.os.version_major`, `facts.kernel.arch`, `facts.network.hostname`,
`facts.network.default_ipv4.address`, `facts.system.package_manager`. Unknown values are
`nil`. Reading a section that could not be gathered stops the run and says why.
Files in `/etc/caravel/facts.d` (YAML, JSON or programs that print either) add custom
facts beside these, such as `facts.pp_role`; one a host does not have is `nil`.
`caravel apply --report` includes all of them.

## Example

```lua
local core = caravel.core
-- Facts choose what differs between hosts.
local vim = if facts.os.family == "redhat" then "vim-enhanced" else "vim"
core.Package{ name = vim }

core.Package{ name = "nginx", refresh = true }

local conf = core.File{
  path = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; location / { return 200 'ok'; } }\n",
  mode = "0644",
}

core.Service{
  name = "nginx", ensure = "running", enable = true,
  reload_if = { conf.changed },
}
```

## Run reports

`--report <file>` writes JSON, and `--output json` prints it to standard output: `status` is
`unchanged`, `changed`, `would_change`, `failed` or `skipped`; `error` explains a failure;
`resources[]` lists each declaration with `type`, `name`, `line`, `status`, `changes[]`
(`property`, `item`, `old`, `new`) and `error`. File content appears only as SHA-256. Command
text and error output are recorded unless the resource sets `sensitive`.
