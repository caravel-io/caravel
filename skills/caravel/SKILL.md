---
name: caravel
description: Write, check and debug Caravel configuration management manifests (.cvl files) and read Caravel run reports. Use when a task involves `caravel apply`, a .cvl file, or configuring a Linux host with Caravel.
---

# Caravel

Caravel configures a Linux host from a manifest: a Luau script with the `.cvl`
extension. Resources run immediately, top to bottom, and the first failure stops the run.

## Workflow

1. Write the manifest.
2. Preview it: `caravel apply site.cvl --check --diff`. Nothing is changed, but the code and its
   guards run, so do not do this with code that nobody has read.
3. Apply only when the user asks for it: `sudo caravel apply site.cvl --report run.json`.
4. Run it again. A well-written manifest reports 0 changed the second time.

A run prints one line for each resource that changed, then a summary:

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/motd (content, mode 0600 -> 0644)
failed: Service nginx at init.cvl:9: service "nginx" is not found
3 resources: 1 unchanged, 1 changed, 1 failed in 1.2 s
```

`--verbose` also lists what is unchanged, and where everything is declared. To read the result
with a program, use `--output json`; see "Run reports".

The first line says what runs where. For code that is in no file, use `caravel apply -e 'CODE'`, which runs in the project of
the current folder and takes the same options. The history of the shell and the list of processes show the code, so never put a
secret in it.

Also useful: `caravel facts [name]` shows what `facts` holds on a host. Two commands check code without looking at the system:

- `caravel lint` finds what is wrong on every host, and works on any computer. Run it after every change. It runs every `.cvl` file of the project; name a
  manifest to run only that one. It says nothing about a file whose name the code puts together, such as `require("data/" .. facts.network.hostname)`, nor about
  `error` and `assert`.
- `caravel fmt` writes every `.cvl` file of the project in the style of Caravel. Run it after you wrote code.
- `caravel validate` checks that everything works on the hosts, each with its facts and the manifest that its agent applies. On such a host, that is this host.
  Elsewhere it asks the caravel-server in `[server]` in `Caravel.toml`, which needs an access token; `--hosts 'web*'` checks only some. Without a server, use
  `--facts facts/web1.json`, with a file from `caravel facts --output json` on web1, or name the manifest to check it for this machine.

A host can have an agent, which applies its manifest every 30 minutes and undoes changes made by hand, so change the code instead. `caravel ai skill agent` prints
the skill for running a host: its settings, code from git, trying a branch, pausing, earlier runs, and restoring a file that a run replaced. `caravel ai skill server` prints the one for a caravel-server.

Never apply a manifest to a machine just to test it; use `--check`. `onlyif` and
`unless` commands do run during `--check`, so they must not change anything.

## Language rules

- Luau, not PUC Lua. There is no `io` library or `os.execute`.
- `require` loads other manifests; see "Caravel directories".
- `ensure` values are strings: `ensure = "present"`. A bare `present` is an error.
- Reading an undefined variable is an error.
- Write each parameter on a line of its own, with the `=` of a declaration aligned, as in the examples here.
- Unknown resource fields are errors. So is reading a property a resource or `facts`
  does not have (`conf.chagned`).
- `mode` is an octal string: `mode = "0644"`.
- Declaring the same thing again, such as one file or package, is fine. Code runs from top to bottom, so the
  last declaration wins; if two differ, every run changes it twice.
- `local AppFile = caravel.core.File.with{ owner = "app" }` makes a resource with defaults, for any
  resource. `AppFile{ path = p }` uses them, and its own parameters win. Tables and `on_change` are
  replaced, not merged. Use it when several declarations repeat the same parameters.
- Every declaration **manages** its resource. `File{path = p}` creates `p` if missing.
  There is no read-only lookup, so do not declare something just to inspect it.
- In `--check`, something missing (a parent directory, user, source, package or unit) is
  an error unless an earlier step would change, in which case it reports "would change". Any earlier step counts, as
  Caravel cannot know what it would supply. So on a new host, `--check` does not find a folder that nobody declares,
  or a package that does not exist: only a real run does.
- Parent folders are not made. Declare each one before what is in it:
  `for _, path in ipairs({ "/opt/app", "/opt/app/etc" }) do File{ path = path, ensure = "directory" } end`.

## Caravel directories

A directory can hold code split over several files:

```text
my-config/
  Caravel.toml        marks the project; it may be empty
  init.cvl            what `caravel apply .` runs; optional
  hosts/db1.cvl       caravel apply hosts/db1.cvl
  manifests/role/web.cvl       only requires profiles
  manifests/profile/web.cvl    resources; require("manifests/profile/web")
  files/motd          source = "files/motd"
  templates/app.tmpl  template = "templates/app.tmpl"; not in files/, which is copied as is
```

```sh
caravel apply ./my-config --check
```

The folder with `Caravel.toml` is the **base**: every path starts there, also in manifests further
down, such as `hosts/db1.cvl`. `caravel init` makes a project with empty folders for roles, profiles, data, files and templates, and `caravel init --module motd` a
module in a repository of its own. With `--example`, a small example is in the folders, and with `--bare` there are none.

`Caravel.toml` accepts only these keys, and `[tags]`, described in "Data and
secrets":

```toml
manifest = "init.cvl"    # what `caravel apply .` runs, if not init.cvl
caravel = ">=0.9"        # Caravel versions that can run this code

[dependencies]           # see "Modules"
apache = { path = "modules/apache" }
motd = { git = "https://github.com/example/caravel-motd", tag = "v1.0.0" }
```

`require(name)` loads `name.cvl` or `name/init.cvl` from the base, wherever the calling
file is. It runs the file once and returns what the file returned, so a file can return a
table or function. Nothing outside the base can be required, and cycles are errors.

For several hosts, use roles and profiles, unless the project does it another way. All resources go in
profiles. Each sets up one thing completely, such as a web server with its package, files and service, and reads its own values with
`require("data/...")`. A profile does not require another profile: only the role puts them together. A file in `data/` only holds values, and cannot declare a resource. Each `require` of it returns a new table, while other files run once. By convention, a role only has `require` lines, in the
order in which they run, and each host has one role. Software with settings that somebody may want to change is a module, also if one profile uses it, and so is what
several profiles need: `caravel module new-resource grog.Server` makes one in the project. The profile passes it values by name, as in `port = host.grog_port`; a `nil` is the same as
leaving the parameter out. A module never reads the data of the project.
Apply a role with `caravel apply manifests/role/web.cvl`, and check all with
`caravel lint`. No `init.cvl` is needed.

A relative `source` or `template` also resolves from the base, not from the file that uses it.

A manifest with no `Caravel.toml` in its folder or one above uses its own folder as its base.

## Modules

With the `[dependencies]` above, the file `modules/apache/VirtualHost.cvl` is a resource,
`caravel.apache.VirtualHost{ ... }`, with no `require`. `caravel module docs apache` prints its
parameters, and `caravel module build apache` writes them to the module's `docs` folder, to commit
with it.

`caravel.extras` comes with Caravel and needs no entry in `Caravel.toml`: `FileBlock`, `IniSetting`, `JsonSetting`, `KernelModule`,
`KnownHost`, `LogRotate`, `SudoRule` and `Tidy`. `caravel module docs extras` prints their parameters.

A module from git has one of `tag`, `branch` or `rev` (a full commit), and `dir` if it is not at the
top of its repository. `caravel module add <address> --tag v1.0.0` adds one. `Caravel.lock` holds the
commit: do not edit it. After changing a version, run `caravel module update motd`. Modules run as
root, so do not add one that the user did not ask for.

A repository that is itself a module has `[module]` with its `name` in `Caravel.toml`, and its files
beside it.

To write or change a module, in Luau or in Rust, first read the skill for that: `caravel ai skill module` prints it. It has every step
from an empty folder to a release. In short: `caravel module new-resource apache.VirtualHost` writes an example that works in Luau, which combines
existing resources, and `--rust` one for what those cannot do. Write a module only if a manifest or a function in it does not suffice.

## Templates

For a config file with loops or conditions, use `File{ path = ..., template =
"templates/x.tmpl", vars = { ... } }` (instead of `content` or `source`). In the template,
`<%= value %>` inserts, `<% code %>` runs Luau, `<%# %>` comments. With
`vars = { sites = {...}, admin = "blackbeard" }`:

```text
# Ask <%= admin %>
<% for _, site in ipairs(sites) do %>
server_name <%= site.name %>:<%= site.port or 80 %>;
<% end %>
```

- The names in `vars` are used directly: `admin`, not `vars.admin`. Besides these, there are only `facts`, basic Luau
  and `to_json`. An undefined name or a `nil` value is an error.
- There is no `-%>`, and no need for it: a `<% %>` alone on its line leaves no blank line behind.

A `nil` or a table in a backtick string is an error too: write `` `{site.port or 80}` `` or `table.concat(list, ", ")`.

## Data and secrets

Data is plain Lua: a file that returns a table, loaded with `require`, chosen with facts.

Secrets are encrypted per value (`caravel.secret("...")`) or
per file (a `File` `source` ending in `.age`). `data/<hostname>.cvl` and
`data/<hostname>/` are readable by that host, and `data/common.cvl` and `data/common/` by every host. Other files are shared in
`[files]` in `secrets.toml`, with hosts, patterns and tags, such as `["web1", "db*", "@mail"]`. `[tags]` in `Caravel.toml` has
the tags, such as `mail = ["mail1", "mail2"]`. The people in `[admins]` can read everything. Give each host only what it needs.

- In a manifest, open the secrets of a data file before you use one: `local data = require("data/web1")`, then `data.unseal()`. From then on they are normal strings. Every host can use
  the other values of the file without it. `unseal()` fails on a host that may not read the secrets, and reading one without it is an error that `caravel lint` finds. It only opens
  what this `require` or `caravel.merge` returned.
- For a whole file in JSON, YAML or TOML, set `content = caravel.json.encode({...})` on a `File`, or
  `caravel.yaml` or `caravel.toml`; `decode` turns text into a table. `caravel.read("data/x.yaml")` reads a file of
  the project, `caravel.merge(common, host)` merges tables deeply, and there are `caravel.base64.encode`,
  `caravel.base64.decode` and `caravel.sha256`.
- Never write a plaintext secret into the repository, and never decrypt one to show it
  unless the user asks.
- To add a value: `caravel secrets encrypt --to data/web1.cvl` and put the printed string
  inside `caravel.secret( )`, or ask the user to run `caravel secrets edit data/web1.cvl`. If the
  user has already written `caravel.encrypt("...")` in files, `caravel secrets encrypt` encrypts
  them all.
- `caravel.unlock{ key = ..., hash = ... }` at the top of a data file is the key of its secrets, for everyone who can read it. Caravel writes it. Never change,
  copy or remove it.
- Access takes two steps, for people and hosts:
  1. Make a key: `caravel secrets key create` for a person, `sudo caravel secrets key create --host` on a machine. It prints the public half.
  2. Add it: `caravel secrets admin add NAME age1...`, or `caravel secrets host add web1 age1...`. This also encrypts the files for it. `remove` takes one
     out, and `--replace` is for a new key under the same name.
- `caravel secrets share data/smtp.cvl mail1 @web` lets hosts and tags read a file, and `unshare` takes that back.
- All of these take the private key of somebody who can read the files already, so mostly the user runs them.
- `caravel secrets rekey` is only for after a change of `secrets.toml` or `[tags]` by hand, a renamed file, or a merge. Until then, `edit` and `encrypt` refuse to
  write a secret in any file. It prints who gets access: show that to the user before you use `--yes`.
- `caravel secrets host remove` does not change `[tags]` in `Caravel.toml`. It says which tags still name the host: take it out there.
- These give access to secrets. Without a terminal they stop and print who would get
  it. Show the user the names and the keys, and only use `--yes` after the user agreed to exactly these.
  Say where a key is from, above all if it is from a file or a website. After somebody was removed, tell the user which passwords to change, as the command lists them.
- `encrypt --to FILE` reads the value from standard input. `--key-file FILE` names a private key that is not in the usual place, also for
  `caravel apply`. Never read, print or copy a private key, which is in a `key.txt`.
- `caravel secrets status` shows who can read what. It needs no key. `secrets.toml` holds only public keys and is safe to commit.
- `caravel lint` reports values left unencrypted, and access that is not applied yet.
- Set `owner`, `group` and `mode` on every file that holds a secret. Without `mode`, an existing
  file that every user can read stays that way, with a warning.
- After a merge conflict in a `caravel.unlock`, take the whole call from the side that took a reader out, or from either if none did; the user then runs
  `caravel secrets rekey`. If that says that a secret was encrypted for another key, take the call of the other side, and never ask for the passwords again before that was tried.
- A value only opens in the file it was encrypted for: do not copy or move
  `caravel.secret(...)` strings between files. Renaming a whole file is fine, and needs a `rekey` if that changes who can read it.

## Reacting to changes

Declare the `Package`, then each `File`, then the `Service`, which reloads if a file changed:

```lua
caravel.core.Package{
  name = "nginx",
}

local conf = caravel.core.File{
  path   = "/etc/nginx/nginx.conf",
  source = "nginx.conf",
}

caravel.core.Service{
  name      = "nginx",
  ensure    = "running",
  reload_if = { conf.changed },
}
```

- `reload_if` and `restart_if` take a list of **booleans** and act if any is true, once, and not if this declaration
  just started the service. If a run fails before it gets to the service, the next run still reloads it.
- If the service is declared before the file, such as in a file that you `require`, use `on_change = web.reload` on the file. Every resource
  accepts `on_change`: a function, or a list of functions, run **once each at the end of the run** if it
  changed. `web.reload` is queued, not called: write no parentheses. A queued restart replaces a queued reload of
  the same service. If the run fails, the next run that gets to the end does what was queued.
- Calling `web.restart()` or `web.reload()` runs immediately, every time it is called. An `if conf.changed` around
  it is not remembered after a failed run.
- None of these starts a stopped service; `ensure = "running"` does that.
- `ensure = "restarted"` or `"reloaded"` acts on every run. Use it only in a manifest that is run by hand.
- For a command that should only run after a change, declare the `Exec` with `on_demand = true`
  and give its `run` to `on_change`. Calling a method that changes something also triggers
  that resource's own `on_change`, so file, build and restart can be chained.

## Handling failures

The first failure ends the run, also inside `pcall`. `caravel.try` is for what has to happen after one:

```lua
caravel.try{
  run        = function()
    caravel.core.Exec{
      name    = "prepare the disk",
      command = "/usr/local/sbin/prepare-disk",
      creates = "/srv/data/ready",
    }
  end,
  on_failure = function(failure)
    caravel.core.Exec{
      command     = 'logger -t setup "$REASON"',
      environment = {
        REASON = failure.message,
      },
    }
  end,
  always     = function()
    caravel.core.Service{
      name   = "monitoring",
      ensure = "running",
    }
  end,
}
```

- `run` is needed, and at least one of `on_failure` and `always`.
- After `on_failure` and `always`, the run ends and has failed. With `go_on = true`, the manifest goes on after the block, and the run is no
  failure. Only use that if the user wants the rest of the manifest without what failed.
- `failure` has `message`, `resource` (such as `File /etc/motd`, or `nil`) and `at` (such as `init.cvl:12`). Never put `message` in the text
  of a command, as it can have anything in it: use `environment`, as above, or the `content` of a `File`.
- An `on_change` of what `on_failure` or `always` declare is left to the next run, unless there is `go_on`. Call `web.restart()` there instead.
- Do not wrap a whole manifest in it without a reason: a run that fails is reported anyway, and the next run does the rest.

For something after every run of a project, or every one that failed, list manifests in `Caravel.toml` instead:

```toml
[events]
on_failure = ["manifests/handle_fail.cvl"]
always = ["manifests/send_report.cvl"]
```

They are ordinary manifests, run after the one that was applied and in the same run. In them, `caravel.failure` is the failure, or `nil`.
`resource` and `at` can be `nil` too: write `failure.resource or "the code"` in a text. They do not run for `caravel apply -e`.
If a `caravel.try` with `go_on` dealt with the failure, `on_failure` here does not run.

## Coming from Ansible

- A role is a profile, or a module if it takes parameters; a playbook is a role that only requires profiles. `group_vars` and
  `host_vars` are files in `data/`, chosen by facts. Each host applies its own role: no inventory, `delegate_to` or tags.
- `when` is `if`, `loop` is `for`. A list of packages is one `Package` with a list as `name`, which is much faster than a loop.
- A check with `register`, then a task with `when`, is one `Exec` with `unless`, `onlyif` or `creates`. An `Exec` without a
  guard runs, and counts as changed, every time. `failed_when: rc not in [0, 1]` is `returns = { 0, 1 }`.
- `notify` is `on_change`, or `reload_if` on the service. `daemon-reload` happens by itself.
- `get_url` is a `File` with an `https://` address as `source`, and `unarchive` an `Archive`, not an `Exec` with `curl` or `tar`.
  `lineinfile` is `FileLine`, and `blockinfile` and `ini_file` are `caravel.extras.FileBlock` and `IniSetting`.
- `block` with `rescue` and `always` is `caravel.try` with `on_failure` and `always`; see "Handling failures". `ignore_errors` is `go_on = true` there.
- Files in `/etc/ansible/facts.d` go in `/etc/caravel/facts.d`, ending in `.json` or `.yaml`. `ansible_local.site.rack` is then
  `facts.rack`, without the name of the file. They are read when a run begins, so what a manifest writes there counts from
  the next run on.
- Vault files cannot be read. Have the user decrypt them, and encrypt the values again as in "Data and secrets".
- In Jinja templates, `{{ x }}` is `<%= x %>`, `x.y | default(1)` is `x.y or 1` (a name of `vars` itself must be there, so give
  its default in the manifest), and `| join(",")` is `table.concat(x, ",")`. A `{{ x }}` that is left over is not an error, as
  it is copied as it is, so search for them.

## Resources

Each call returns a handle with the resource's properties, plus `changed`. They are read when the code asks, so they are right also after
something else changed them. In `--check`, what would change reads as `(unknown)`, an empty list or `nil`.
`caravel.core.File.get{ path = "/etc/hosts" }` returns the properties of something without managing it, and fails if it is not there. It takes
only what names the thing, and most resources have it. A property without a `?` in its type is always there, so do not write
`or {}` after it. `caravel lint` does not look at the system: such a property is then an empty list, the text
`(unknown)`, 1 or `false`, and others are `nil`.

<!-- BEGIN GENERATED: cargo run --example gendocs -->
### caravel.core.File

A file, directory or symbolic link.

A relative `source` or `template` starts at the base: the project's top directory, or
the folder a single manifest is in. With none of `content`, `source` and `template`, an
existing file keeps its content and a missing one is created empty.

Parent directories are not created: declare them first. `"absent"` removes a
directory only if it is empty, and a file, directory or link does not take the place of one of the other two. With
`force = true`, a directory is removed with everything in it, and whatever else is at the path is replaced. Content is never
written to the target of a symlink: declare the target itself. Changing the owner or group
clears setuid and setgid unless `mode` sets them. A new owner also takes away the right to
write from the group and others, and any ACL, as the old owner may have given those.

Symlinks among the directories of `path` are followed only if no other user could have
made them, so `/var/run` works but a link in someone's home directory is an error.

With `ensure = "directory"` and a `source` folder, the folder is copied with all its
files, directories and links. `owner`, `group` and `mode` apply to all of it. Without a
`mode`, new files get `0644`, or `0755` if they can be executed in the source. If a file becomes
executable in the source later, the copy becomes executable as well, but Caravel never removes that permission again. Other files in the directory are left alone unless `purge` is set.

With `purge = true`, everything in the directory is deleted that is neither in `source` nor in `keep`. Declaring a file that
a purge would delete is an error, whichever resource it belongs to, until you add the file to one of the two. An entry of `keep`
that is a link only keeps the link, and not what it leads to. If that is in the same directory and would be deleted, it is an
error too.

With an address as `source`, the file is downloaded, and replaced only once the download is
complete. Set `sha256` to be sure of what you get. Check mode does not download, so
`--diff` shows nothing for it there. The address is in the output and reports, without a
password before the `@`, but with everything after a `?`, such as a token.

#### Examples

```lua
caravel.core.File{
  path     = "/etc/sudoers.d/ops",
  content  = "%ops ALL=(ALL) ALL\n",
  mode     = "0440",
  validate = "visudo -cf %s",
}
```

```lua
caravel.core.File{
  path   = "/usr/local/bin/jq",
  source = "https://github.com/jqlang/jq/releases/download/jq-1.7.1/jq-linux-amd64",
  sha256 = "5942c9b0934e510ee61eb3e30273f1b3fe2590df93933a93d7c58b81d19c8ff5",
  mode   = "0755",
}
```

A directory that only has what is in the project, and one file that is declared on its own:

```lua
local myhost = caravel.core.File{
  path     = "/etc/nginx/conf.d/myhost.conf",
  template = "templates/myhost.conf.tmpl",
}

caravel.core.File{
  path   = "/etc/nginx/conf.d",
  ensure = "directory",
  source = "files/nginx/conf.d",
  purge  = true,
  keep   = { myhost.path, "extra_confs/my2host.conf" },
}
```

A directory that should be empty, such as the one with the messages that Ubuntu shows after a login:

```lua
caravel.core.File{
  path   = "/etc/update-motd.d",
  ensure = "directory",
  purge  = true,
  keep   = {},
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path. |
| `ensure` | "present", "absent", "directory", "link" | What should be at the path. Defaults to `"present"`, a regular file. |
| `content` | string | Text of the file. Only one of `content`, `source` and `template`. |
| `source` | string | File to copy the content from, such as `"files/motd"`. A source ending in `.age` is decrypted, and the file is then treated as `sensitive`. With `ensure = "directory"`, a folder to copy with everything in it. Otherwise it can also be an `https://` address, or an `http://` one with `sha256`. |
| `sha256` | string | SHA-256 of the file at the address in `source`. Anything else is refused, and nothing is downloaded while the file has this content. For a new version, change it along with `source`. Without it, Caravel trusts what the server sends, and downloads again only when `source` changes or someone edited the file. So an address that always has the latest version is downloaded once. |
| `template` | string | Template to build the content from, such as `"templates/app.conf.tmpl"`. |
| `vars` | table | Values the template can use, by name. |
| `owner` | string or number | Name of a user, or a number such as `1000`, which need not belong to a user of this system. |
| `group` | string or number | Name of a group, or a number. |
| `mode` | string | Octal string such as `"0644"`. New files default to `"0644"` and directories to `"0755"`, and an existing file keeps its mode. Without `mode`, there is a warning if the file holds a decrypted secret and every user can read it. When copying a folder this is the mode of the files; directories can also be entered by whoever can read them, so `"0640"` gives them `"0750"`. |
| `target` | string | Where a link points. Required with `ensure = "link"`. |
| `validate` | string | Command that must succeed before new content is put in place. `%s` is the file to check; do not quote it. It gets the same environment as an `Exec`. It fails if the command changes that file. Not run in check mode. Whoever owns the folder can replace the file between the check and the change, as they can at any other time. |
| `replace` | boolean | `false` writes the content only when the file does not exist. |
| `purge` | boolean | Delete whatever is in the directory but neither in `source` nor in `keep`. At least one of them is needed: with neither, it is an error, so that a `source` that somebody forgot does not delete everything. Not for a directory that holds the system, such as `/etc`, or a link that leads to one. |
| `keep` | list of strings | A list of paths that `purge` leaves alone. Each is absolute, or relative to `path`, the directory itself, and not to the project as for `source` and `template`. If one is a directory, everything in it stays as well. It may be declared elsewhere, belong to a package or another program, or not exist yet, but it may not be in `source` too. An empty list, `keep = {}`, empties the directory if there is no `source`. An entry that is `nil` counts as none, so look at `--check` first if an entry comes from a variable. |
| `force` | boolean | Replace whatever else is at the path, such as a link, or a directory where a file should be. With `ensure = "absent"`, delete a directory that is not empty. In both cases, everything in the directory is deleted, and its files are kept in the [history](../guide/history.md) as far as its limits allow. If something is mounted in the directory, it is an error. Directories that hold the system, such as `/etc` and `/usr`, are never deleted, but those in them can be. Defaults to `false`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Keep what this holds off the screen and out of reports: contents and their hashes, diffs, commands and what they print. `(sensitive)` takes their place, and errors leave out the details. The name and path stay. The old version of a file is still kept for `caravel history`, where only root can read it. A decrypted secret turns this on by itself. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalized path. |
| `ensure` | string | `"present"`, `"directory"`, `"link"`, `"special"` or `"absent"`. |
| `sha256` | string | SHA-256 of the content; files only. |
| `content` | string | The content of a text file up to 16 MiB. For any other file it is `nil`, with a warning that says why. |
| `files` | list of strings | The names of what is in it, sorted; folders only. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `owner` | string | Owning user. |
| `group` | string | Owning group. |
| `mode` | string | Octal mode such as `"0644"`. |
| `size` | number | Size in bytes; files only. |
| `modified` | number | When the content last changed, in seconds since 1970, to compare with `os.time()`. |
| `target` | string | Where a symbolic link points. |

`File.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `path`, and is an error if there is no such thing, so `ensure` is never `"absent"` in what it returns.

### caravel.core.FileLine

One line in a file, leaving the rest alone.

Without `match`, the line is added at the end unless the file has it. With `match`, the
line that matches is replaced, and the line is added at the end if none does. If several
different lines match, the run stops, as it cannot tell which one is meant. To remove them all, set `all`.

`before` and `after` choose another place to add it. They do not move a line that is
already there. With `before`, only the lines above that place count, for both `line` and `match`.

The file must exist, except with `ensure = "absent"`. A new file takes its place, with the
same owner, mode, line endings, ACLs and extended attributes. Another name for it, made with
a hard link, keeps the old content. A symbolic link is an error, and so is a file that
is mounted, such as `/etc/hosts` in a container. If something else changes the file while
`validate` runs, the run stops.

Do not also set the content of the same file with `File`: each would undo the other. There is
a warning when this adds a decrypted secret to a file that every user can read.

The patterns are those of the [regex crate](https://docs.rs/regex/latest/regex/#syntax), which
has no look-around and no `\1`. Write one that has a backslash in double brackets, as in
`match = [[^\s*Port\s]]`: in a quoted string, Luau drops the backslash.

In this example, `before` keeps the line out of the `Match` blocks at the end of the file, and
`match` away from what is in them. On a
new machine, declare the `Service` first, as `sshd -t` needs what sshd makes when it first
starts.

#### Examples

```lua
caravel.core.FileLine{
  path     = "/etc/ssh/sshd_config",
  line     = "PermitRootLogin no",
  match    = "^#?PermitRootLogin",
  before   = "^Match",
  validate = "sshd -t -f %s",
}
```

Remove every entry for a server that is gone, whatever it says:

```lua
caravel.core.FileLine{
  path   = "/etc/fstab",
  match  = "^nfs1:",
  ensure = "absent",
  all    = true,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the file. |
| `line` | string | The whole line, without a line ending. Required, except that with `ensure = "absent"` there can be a `match` instead. |
| `match` | string | Regular expression for the line to replace. It must also match `line`, so that the next run finds it again. It can match any part of a line unless it has `^` or `$`. |
| `before` | string | Regular expression. If the line has to be added, put it above the first line that this matches, or at the end if there is none. `match` then only looks above that line, so that it leaves a setting of the same name in a later section alone. |
| `after` | string | Regular expression. If the line has to be added, put it below the last line that this matches, or at the end if there is none. Only one of `before` and `after`. |
| `ensure` | "present", "absent" | Whether the line should be there. Defaults to `"present"`. `"absent"` removes every copy. |
| `all` | boolean | With `ensure = "absent"` and `match`, remove every line that matches, also if they differ. Without it, that is an error, so that a `match` that is too wide does not take away more than you expect. `--check --diff` shows which lines go. A `match` that fits every line is an error even so. |
| `validate` | string | Command that must succeed before the file is replaced. `%s` is the file to check; do not quote it. Not run in check mode. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Keep what this holds off the screen and out of reports: contents and their hashes, diffs, commands and what they print. `(sensitive)` takes their place, and errors leave out the details. The name and path stay. The old version of a file is still kept for `caravel history`, where only root can read it. A decrypted secret turns this on by itself. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalized path. |
| `line` | string | The line that is there now: that of `line`, or else the first one that `match` fits. `nil` if there is none. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

### caravel.core.Exec

A command, run with `/bin/sh -c`.

It runs every time unless a guard skips it, so add a guard or trigger it from
another resource's `on_change`. The environment is not inherited: the command gets a
fixed `PATH`, `HOME`, `LANG` and `LC_ALL`, plus `environment`. Secrets belong in
`environment` and not in `command`. So does text that you do not control, such as some facts, as the
shell would run what such text holds if it were in `command`. The umask is always `022`.

With `on_demand = true` it only runs when its `run` method is called, such as from another
resource's `on_change`.

A guard that exits 126 or 127 (not executable, not found) fails the run. On Debian
and Ubuntu `command -v` exits 127 for a missing tool, so test for a tool with
`onlyif = "command -v x >/dev/null || exit 1"`. The same goes for one that is ended by a
signal. In check mode, the command then counts as one that would run. The shell has no
`pipefail`.

The command has no terminal, and its standard input is empty, so it cannot ask anything. At
its timeout, or when Caravel is stopped, everything it started gets `SIGTERM`, and `SIGKILL`
two seconds later. What it leaves in the background goes on when the command ends, except
when the agent ran it: systemd then stops it with the agent. Send the output of such a
program to a file or `/dev/null`, or start it as a `Service`.

#### Examples

```lua
caravel.core.Exec{
  name    = "initialize database",
  command = "initdb -D /var/lib/db",
  creates = "/var/lib/db/PG_VERSION",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `command` | string | **Required.** The shell command. |
| `name` | string | Shown in output and reports instead of the command. |
| `on_demand` | boolean | Do not run where it is declared, only when `run` is called. |
| `creates` | string | Skip if this absolute path exists. |
| `unless` | string | Skip if this command succeeds. Runs in check mode too, so it must not change anything. |
| `onlyif` | string | Skip unless this command succeeds. Runs in check mode too. |
| `cwd` | string | Absolute working directory for the command and its guards; `/` if omitted. |
| `user` | string | Run the command and its guards as this user, with their groups, `HOME`, `USER` and `LOGNAME`. Needs root, and Linux. The default is the user running Caravel. |
| `environment` | table of strings | Extra environment variables. |
| `returns` | list of numbers | Exit codes that count as success. Default `{0}`. For a command ended by a signal, it is 128 and the number of the signal, as in a shell. |
| `timeout` | number | Seconds allowed per attempt, for the command and each guard. Default 300; 0 disables. |
| `tries` | number | Total attempts. Default 1. |
| `delay` | number | Seconds between attempts, if there are several `tries`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Keep what this holds off the screen and out of reports: contents and their hashes, diffs, commands and what they print. `(sensitive)` takes their place, and errors leave out the details. The name and path stay. The old version of a file is still kept for `caravel history`, where only root can read it. A decrypted secret turns this on by itself. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `command` | string | The command as declared. |
| `changed` | boolean | Whether it ran, or in check mode would run. |
| `duration` | number | Seconds that it took, such as `0.25`, without earlier `tries` that failed; `nil` if it did not run. |
| `exit_code` | number | Exit code; `nil` if it did not run. This, the duration and the output are of the last time that `run` was called, if it was. |
| `stdout` | string | First 1 MiB of standard output; `nil` if it did not run. |
| `stderr` | string | First 1 MiB of standard error; `nil` if it did not run. |

#### Methods

| Method | Description |
|---|---|
| `run()` | Run the command now, unless a guard skips it; as an `on_change` value, at the end of the run. Every call runs it again. |

### caravel.core.Package

Packages managed with apt or dnf, from their repositories or from a file.

Names must be real packages; installing a virtual name is an error that lists the providers.
Groups, such as `@core`, and wildcards are not accepted. Installing can remove packages
that conflict, as the native tool decides, and removing a package removes those that need
it. What it brought along and nothing needs any more stays, until you run
`apt autoremove` or `dnf autoremove`. These never take a package that you declare: if something else
brought it along, Caravel marks it as wanted, as `apt-mark manual` and `dnf mark install` do. Removing with apt leaves configuration files
behind. An update keeps configuration files that were changed, and puts the new one
beside them, as `.dpkg-dist` or `.rpmnew`.

A package that would change but is held, with `apt-mark hold` or `dnf versionlock`, is an
error. While another apt or dnf works, Caravel waits up to two minutes. If dpkg was interrupted, such as by a
power cut, Caravel first has it finish, with `dpkg --configure -a`, and warns of that.

Before it installs something, Caravel refreshes the package index, the list of packages
that the repositories have. It does so once per run, and again if apt's list of
repositories changed since. When everything is installed, the mirrors are not contacted.
`"latest"` needs a recent index on every run, so it refreshes one that Caravel last
refreshed more than an hour ago. If refreshing fails, Caravel prints a warning and goes on
with the index it has.

Check mode does not refresh the index. A name or version that is not in it is an error,
unless there is no index yet or an earlier step may add the package. A package of a dnf
module that is not enabled, or one that is excluded, counts as not there.

With a `source`, the package comes from a `.deb` or `.rpm` file: a path on this machine, a file of the project, or an address. It is
installed if it is not there, or has another version than the one that the file says, which can be a downgrade. The name of the
file does not matter. What the package needs comes from the repositories. A file with the same version but other content
changes nothing. If a repository has a newer version, a system upgrade can install that, and Caravel then goes back to
the file. A file that holds another package than `name`, or one for another processor, is an error.

**Whoever can change the file, or what the address sends, has control of this machine**, as a package runs scripts as root. apt does not
look at the signature of a file, and neither does dnf unless `localpkg_gpgcheck` is set in `/etc/dnf/dnf.conf`. So keep files where only root
can write, and set `sha256` for an address. Caravel installs a private copy, which nobody can change between the check and the installation.

Check mode does not download, so if another version is installed than the one that came from the address, it says
`(unknown)` for the new one. It does not look at what else the package needs. It reads a file as it is now, also if an
earlier step would replace it. A file that is not there yet is an error, unless an
earlier step would change something and may supply it.

#### Examples

```lua
caravel.core.Package{
  name = { "curl", "jq" },
}
```

```lua
caravel.core.Package{
  name   = "myapp",
  source = "/opt/packages/myapp_1.2.0_amd64.deb",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string or list of strings | **Required.** The package, or a list of several, which one run of apt or dnf installs or removes together. |
| `ensure` | "present", "absent", "latest" | Defaults to `"present"`: installed, at any version. `"latest"` also upgrades it whenever a newer version is available. |
| `version` | string | Exact version, or a prefix such as `"1.26.*"`, of which the newest is installed. Needs a single package. May downgrade. The release is part of a version, as in `"1.26.3-1.el9"`, so write `"1.26.3-*"` for any. The epoch, as in `"2:1.26.3-1"`, may be left out. End a prefix with a dot or a dash, as `"1.2*"` also fits 1.20. |
| `source` | string | File to install the package from, such as `"/opt/packages/myapp.rpm"`. A relative path is a file of the project. It can also be an `https://` address, or an `http://` one with `sha256`. Needs a single package, and not `version` or `"latest"`. With `"absent"`, it is not used. |
| `sha256` | string | SHA-256 of the file at the address in `source`. Anything else is refused. For a new version, change it along with `source`. Without it, Caravel trusts what the server sends, and downloads again only when `source` changes or another version is installed. So an address that always has the latest version is downloaded once. |
| `refresh` | boolean | Whether to refresh the package index before installing something, and for `"latest"`. Defaults to `true`. With `false`, something else must keep the index current, though dnf still refreshes one that is too old by its own settings. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string or list of strings | The package, or the list of them, as declared. |
| `ensure` | string | `"present"` if all are installed, otherwise `"absent"`. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `version` | string | Installed version, when `name` is a single package. The newest, if there are several. |
| `versions` | table of strings | Installed versions by package, when `name` is a list. |

`Package.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing, so `ensure` is never `"absent"` in what it returns.

### caravel.core.PackageRepo

A repository for apt or dnf to install packages from.

When it changes, the index of this repository is refreshed, so that a `Package` declared
next can use it. If that fails, the repository is put back as it was.

Packages must be signed, by the key in `key`. A key from a URL is trusted as it is found
when it is first downloaded, unless `key_fingerprint` says which key it must be. It is
not downloaded again until `key` or `key_fingerprint` changes, or somebody changes the file. So
if its owner renews a key at the same address, delete the file, or keep the key in the project.
apt notices a wrong key at once, and dnf only when it installs a package.

It is an error if another file has the same repository in a way that contradicts this one: for
apt the same address with another key, and for dnf the same ID, which is `name`. Such a file
is often made by hand from the instructions of a vendor. Remove it with `File` first.

On RHEL, every key that dnf has used is trusted for packages from any repository, and
stays trusted after the repository is removed. `rpm -q gpg-pubkey` lists them and
`rpm -e` removes one. The rpm of RHEL 8 cannot check signatures made with an ed25519 key.

On Debian and Ubuntu this writes `/etc/apt/sources.list.d/<name>.sources` and
`/etc/apt/keyrings/<name>.gpg`. On RHEL it writes `/etc/yum.repos.d/<name>.repo` and
`/etc/pki/rpm-gpg/RPM-GPG-KEY-caravel-<name>`.

#### Examples

```lua
if facts.os.family == "debian" then
  caravel.core.PackageRepo{
    name       = "docker",
    url        = "https://download.docker.com/linux/debian",
    suites     = { "trixie" },
    components = { "stable" },
    key        = "https://download.docker.com/linux/debian/gpg",
  }
else
  caravel.core.PackageRepo{
    name = "docker",
    url  = "https://download.docker.com/linux/rhel/$releasever/$basearch/stable",
    key  = "https://download.docker.com/linux/rhel/gpg",
  }
end
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Short name, used for the files and as the ID in dnf. |
| `ensure` | "present", "absent" | Whether the repository should be there. Defaults to `"present"`. `"absent"` also removes the key file, but no packages. A repository file that is not from Caravel is an error then, as the system may need it: use [`File`](file.md) to remove one. Without `"absent"`, Caravel takes it over. |
| `url` | string | Address of the repository. For dnf it can hold variables such as `$releasever`. Required unless `ensure = "absent"`, or `mirrorlist` or `metalink` is set. If it has a password, set `sensitive`, and `mode` to `"0600"`, as every user can read the file otherwise. Ordinary users can then not use `apt-cache` or see the repository in dnf. dnf also writes the whole address to `/var/log/dnf.log`, which every user can read. |
| `mirrorlist` | string | dnf only, instead of `url`: address of a list of mirrors, one of which is used. Variables work as in `url`. |
| `metalink` | string | dnf only, instead of `url`: address of a metalink, which is a list of mirrors that also has the checksum of the index, as Fedora and EPEL have them. |
| `key` | string | Public key that signs the packages: a file in the project, such as `"files/docker.asc"`, or an `https://` address. Required unless `unsigned` is set. |
| `key_fingerprint` | string or list of strings | Full fingerprint of the key, as its owner publishes it and `gpg --show-keys` prints it. The run fails if `key` holds any other key. A list allows several, for a file that holds more than one. |
| `unsigned` | boolean | Accept packages that are not signed. Whoever controls the server, or the network if `url` is not `https`, can then run anything as root. |
| `suites` | list of strings | apt only, and required there: releases to use, such as `{"trixie"}`. For a repository without releases, the directory the packages are in, ending in `/`. |
| `components` | list of strings | apt only: parts of the release to use, such as `{"stable"}`. Required unless the suite ends in `/`. |
| `architectures` | list of strings | apt only: architectures to get packages for, such as `{"amd64"}`. Defaults to all that the system is set up for. Set it if apt warns that the repository does not support one of them. |
| `owner` | string or number | User who owns the files. Defaults to `"root"`. |
| `group` | string or number | Group of the files. Left alone if not set. |
| `mode` | string | Octal mode of the repository's file. Defaults to `"0644"`, with a warning if there is a decrypted secret in it. The key is always `"0644"`: it is public, and apt reads it as a user of its own. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `sensitive` | boolean | Keep what this holds off the screen and out of reports: contents and their hashes, diffs, commands and what they print. `(sensitive)` takes their place, and errors leave out the details. The name and path stay. The old version of a file is still kept for `caravel history`, where only root can read it. A decrypted secret turns this on by itself. |
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `path` | string | The file that describes the repository. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

`PackageRepo.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing.

### caravel.core.Archive

A folder with the contents of an archive, such as software that is not in a package.

The folder belongs to the archive. **When any parameter changes, the whole folder is
replaced**, along with anything that was added to it, so keep configuration and data
elsewhere. A folder that already holds something else is an error. The new version is
unpacked beside the old one first, so if that fails, the old one stays.

Caravel notes in `.caravel-archive`, inside the folder, which archive it came from. It does
not notice when someone edits the files.

It unpacks what `tar` can, and `.zip` files if `unzip` is installed. What kind of archive it is
follows from the content, not from the name. `tar` needs a program for each kind of compression, such
as `zstd` for `.tar.zst`, which Debian and Ubuntu do not install by default: declare the
package first. A `.gz` of a single file is not an archive, and is an error. Files are never
setuid, or writable by other users than their owner.

The disk needs room for the old and the new folder at once, and
`/var/tmp` for a download. If the disk is full, the old folder stays. A file system that is
mounted at `path` cannot be replaced, so use a folder inside it.

#### Examples

```lua
caravel.core.Archive{
  path   = "/opt/node",
  source = "https://nodejs.org/dist/v24.0.0/node-v24.0.0-linux-x64.tar.xz",
  strip  = 1,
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
| `max_size` | string | The most disk space that the download may take, and the same for what comes out of it, such as `"500MB"` or `"20GB"`. Caravel stops at that point and leaves the old folder as it was, so that a broken or hostile archive cannot fill the disk. Defaults to `"10GB"`. |
| `owner` | string or number | Owner of the folder and everything in it. Defaults to the user running Caravel. |
| `group` | string or number | Group of the folder and everything in it. Defaults to that of the user running Caravel. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalized path. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `source` | string | Where the archive in the folder came from; `nil` if there is none. |
| `sha256` | string | SHA-256 of that archive. |

`Archive.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `path`, and is an error if there is no such thing.

### caravel.core.GitRepo

A checkout of a git repository, kept at a branch, tag or commit.

With a branch, every run asks the server for the latest commit and moves to it. A tag or
commit stays where it is, without asking again. Check mode asks too, but downloads nothing.

If someone changed files that are in git, or made commits that are not on the server, the
run stops and says so, unless `force` is set. Files that git does not know, or ignores, are left
alone. If a new commit brings a file of the same name, the run stops too. A tag that is moved on the
server is not followed.

Git runs as `owner`, with that user's SSH keys and settings, apart from `core.sshCommand`. It cannot
ask for a password, or whether to trust a new server, so put the server in `known_hosts` first. Every
user can see the address, so one that holds a secret is an error. If `source` is a folder on this
system, git wants it to belong to `owner`.

If a run is stopped while it writes files, the next one completes the checkout.

#### Examples

```lua
caravel.core.GitRepo{
  path   = "/srv/app",
  source = "https://github.com/example/app.git",
  ref    = "v1.4.0",
  owner  = "app",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the checkout. The folder it is in must exist. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. `"absent"` deletes the folder with everything in it. It is an error if there are changes, commits or stashes that exist nowhere else, files that git does not know or ignores, such as uploads, or a second worktree, unless `force` is set. |
| `source` | string | Address of the repository, such as `"https://github.com/example/app.git"` or `"git@github.com:example/app.git"`. One that is not encrypted, such as `http://`, needs a full commit as `ref`. Required unless `ensure = "absent"`. |
| `ref` | string | Branch, tag or full commit. If a branch and a tag share the name, the tag is used. Defaults to the main branch of the repository. |
| `ssh_key` | string | Absolute path of the private SSH key to use, such as a deploy key. `owner` must be able to read it, and nobody else. Defaults to the keys of that user. |
| `shallow` | boolean | Download only the latest commit, without its history. Faster for a large repository, but `git log` and `git describe` then have little to go by. It does not shorten the history of a checkout that has it. |
| `submodules` | boolean | Also check out the submodules, and theirs. They come from the addresses in the repository. The files of one that a new commit no longer has are deleted. |
| `force` | boolean | Throw away changes made in the checkout, commits that are not on the server, and files that are in the way of those in a new commit. |
| `owner` | string | User that owns the checkout and runs git. Defaults to the user running Caravel. Changing it later is an error: remove the checkout first. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalized path. |
| `branch` | string | The branch that is checked out; `nil` if it is a tag or a commit. |
| `tag` | string | The tag of the commit that is checked out, such as `"v1.2.0"`; `nil` if it has none. Of several, it is the one in `ref`, or else the highest version. Whoever can write to the repository chooses it, so do not put it in a command. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `commit` | string | The commit that is checked out; `nil` if there is none. |

`GitRepo.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `path`, and is an error if there is no such thing.

### caravel.core.Service

A systemd service. Nothing is enforced unless a setting asks for it.

After starting, restarting or reloading, the service must still be running a second
later. An edited unit file or drop-in is reloaded (`daemon-reload`) first. The methods `restart` and
`reload`, `restart_if` and `reload_if` never start a stopped service: use `ensure = "running"` for that.
A restart does start one that has failed, as an earlier restart may be what broke it.
If a run restarts the service that it is part of, such as `caravel-agent`, that ends the run, and the
next one does the rest.

#### Examples

```lua
local conf = caravel.core.File{
  path    = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; }\n",
}

caravel.core.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** The unit, such as `"nginx"`. For a template unit name an instance, such as `"getty@tty2"`. |
| `ensure` | "running", "stopped", "restarted", "reloaded" | `"running"` or `"stopped"`. Left alone if omitted. `"restarted"` and `"reloaded"` do that on every run, and start the service if it is not running. They are for a manifest that is applied by hand, as the agent would do it each time. A service that does not exist counts as stopped. |
| `enable` | boolean | Start at boot. Left alone if omitted. |
| `reload_if` | list of booleans | Reload if any is true, such as `{ conf.changed }`, unless this declaration is what starts the service. If a run stops before it gets here, the next one makes up for it. |
| `restart_if` | list of booleans | Restart if any is true, in the same way. Wins over `reload_if`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `since` | number | When it started, in seconds since 1970, to compare with `os.time()`; `nil` if it does not run. |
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

`Service.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing.

### caravel.core.Timer

A command that systemd runs on a schedule.

This writes `/etc/systemd/system/<name>.timer` and `<name>.service`. The command runs with
`/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. What it prints goes to the
journal: `journalctl -u <name>`. `systemctl list-timers` shows when it runs next.

If it is still running when it is due again, that turn is skipped. One that hangs therefore never runs again,
unless you set a `timeout`.

Both files belong to Caravel. It is an error if there is a unit of that name already, from a package
or made by hand. To turn off a timer from a package, use `Service{ name = "<name>.timer" }`.
What `systemctl edit` adds, in files in `<name>.service.d` and `<name>.timer.d`, stays as long as it is about something
else, such as `Nice=`. A file there that changes the command, the user, the schedule or another thing that you
can declare here is deleted, and the [history](../guide/history.md) keeps it.

Every user of the system can read the command, so one that holds a secret is an error. Put
the secret in a `File` that the command reads.

#### Examples

```lua
caravel.core.Timer{
  name     = "backup",
  command  = "/usr/local/bin/backup --all",
  schedule = "Mon..Fri 02:30",
  user     = "backup",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Short name, used for the units. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. `"absent"` does not stop a command that is already running. |
| `command` | string | The shell command. Required unless `ensure = "absent"`. |
| `schedule` | string | When to run, as in systemd's `OnCalendar`: `"daily"`, `"Mon..Fri 02:30"` or `"*:0/15"` for every 15 minutes. `systemd-analyze calendar "<schedule>"` explains one, and says if it never comes, as for `"*-02-30"`. When it changes, the command waits for the next time that is still to come. Required unless `ensure = "absent"`. |
| `user` | string | User to run the command as. Defaults to `"root"`. |
| `persistent` | boolean | Run at the next boot if the system was off at the scheduled time. |
| `timeout` | string | How long the command may take, such as `"1h"` or `"90min"`, in the [form](https://www.freedesktop.org/software/systemd/man/latest/systemd.time.html#Parsing%20Time%20Spans) that systemd takes. Then systemd stops it, and the job has failed. Without it there is no limit, and a job that hangs is never started again. |
| `owner` | string or number | User who owns the unit files. Defaults to `"root"`. |
| `group` | string or number | Group of the unit files. Left alone if not set. |
| `mode` | string | Octal mode of the unit files. Defaults to `"0644"`. One that others can write is an error. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name as declared. |
| `ensure` | string | `"present"` or `"absent"`. |
| `path` | string | The unit file with the schedule. |
| `next` | number | When it runs next, in seconds since 1970, to compare with `os.time()`; `nil` if it is not active. |
| `last` | number | When it last ran by itself, in the same form; `nil` if it has not since the system started, or, with `persistent`, if it never has. |
| `changed` | boolean | Whether it changed, or in check mode would change. |

#### Methods

| Method | Description |
|---|---|
| `run()` | Run the command now and wait for it to finish, however long that takes; as an `on_change` value, at the end of the run. If it is running already, this waits for that and then runs it again. If it fails, so does the run. |

`Timer.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing, so `ensure` is never `"absent"` in what it returns.

### caravel.core.Cron

A command that cron runs on a schedule.

This writes `/etc/cron.d/<name>`, so it does not show in `crontab -l`. The command runs with
`/bin/sh -c`, a fixed `PATH`, and the `HOME` of its user. cron emails what it prints to that
user, or drops it if the system cannot send email. [`Timer`](timer.md) keeps it in the
journal instead, and can be run at any time.

cron must be installed and running. The package is `cron` on Debian and Ubuntu, and
`cronie` on RHEL, where the service is `crond`. Declare its `Service` too. Without cron, this fails. If cron
is there but not running, Caravel gives a warning, but not in the run that creates or changes the job, as the `Service` may
be declared further on.

The command is one line. Every user of the system can see it while it runs, so one that holds
a secret is an error. For anything longer or secret, run a script that a `File` puts in
place. On Debian and Ubuntu, a command over 990 bytes or with `\\` in it is an error too, as
their cron would ignore or change it.

#### Examples

```lua
caravel.core.Cron{
  name     = "clean-cache",
  command  = "find /var/cache/app -type f -mtime +7 -delete",
  schedule = "0 3 * * sun",
  user     = "app",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Short name, used for the file: letters, digits, `-` and `_`, as cron ignores others. It begins with a letter or digit, and has at most 200 characters. |
| `ensure` | "present", "absent" | Whether it should be there. Defaults to `"present"`. A file of that name that is not from Caravel is an error in both cases: use [`File`](file.md) to remove it. |
| `command` | string | The shell command. `%` needs no backslash, unlike in a crontab. Required unless `ensure = "absent"`. |
| `schedule` | string | When to run: minute, hour, day of the month, month and day of the week, such as `"*/15 * * * *"` for every 15 minutes. Or one of `"@hourly"`, `"@daily"`, `"@weekly"`, `"@monthly"`, `"@yearly"` and `"@reboot"`. If both days are set, it runs on either. A range must not go backward: `"22-23,0-6"` for the night, and `"mon-7"` from Monday to Sunday. `"*/90"` in the minutes only runs at minute 0, and `"0 3 31 2 *"` never. On RHEL, `"0~30"` is a random minute. Required unless `ensure = "absent"`. |
| `user` | string | User to run the command as. Defaults to `"root"`. |
| `group` | string or number | Group of the file. Left alone if not set. The owner is always root, as cron ignores files of others. |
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

`Cron.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing.

### caravel.core.Mount

A filesystem mounted on a directory, and its line in `/etc/fstab`.

The directory must exist: declare a `File` for it first. A new filesystem is mounted before
its line is written, so that a wrong one does not stop the system from booting. Add the
option `nofail` for one that the system can boot without.

Only `/etc/fstab` is compared with `options`, not the longer list that `mount` shows. When
they change, the filesystem is remounted. When `source` or `type` changes it is unmounted
first, which fails if something is using it. Another name for the same disk, such as `UUID=` instead
of `/dev/sdb1`, is a change of `source` too. For the root filesystem, both have to be changed by hand.

Some options only have an effect when the filesystem is mounted anew, and a remount does not refuse
all that a mount refuses: `size` and `mode` of `tmpfs` stay when they are taken away, and `data=` of
`ext4` or the quotas of `xfs` cannot change while it is mounted. `sb=` of `ext4` and `logdev=` of `xfs`
are not tried. A `vfat`, such as `/boot/efi`, is
unmounted and mounted again to try its options, unless something is using it.

Swap and lines with several entries for one path are not supported.

Every user can read `/etc/fstab`, so a secret here is an error. For a Windows share, use
the option `credentials=` with the path of a `File`.

Where SELinux is on, the top folder of a new disk has no type, and services may not use it.
Caravel gives it the type of its path. A filesystem in memory or on the network keeps no types of
its own: give all of it one with an option, such as
`context=system_u:object_r:httpd_sys_content_t:s0`. See [SELinux](../guide/selinux.md#new-disks).

#### Examples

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

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the directory to mount on. |
| `ensure` | "mounted", "unmounted", "absent" | `"mounted"`, the default, is mounted now and at boot. `"unmounted"` is only listed in `/etc/fstab`, and needs the option `noauto`, which keeps it unmounted at boot, or `nofail`. Nothing has tried such a line, so without them a mistake in it could stop the system from booting. `"absent"` is neither, and removes every line for the path. |
| `source` | string | What to mount, such as `"UUID=..."`, `"/dev/sdb1"` or `"server:/export"`. A directory or an image file, with the option `bind` or `loop`, needs its absolute path. Required unless `ensure = "absent"`. |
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
| `path` | string | The normalized path. |
| `mounted` | boolean | Whether something is mounted there. |
| `size` | number | Size of the filesystem that is mounted there, in bytes; `nil` if there is none. As with `free`, a network filesystem whose server does not answer can hold this up. |
| `free` | number | What of that users other than root can still fill, in bytes. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `source` | string | What is mounted, as in `/etc/fstab`; `nil` if it is not listed. |
| `type` | string | Type of filesystem, as in `/etc/fstab`. |
| `options` | string | The options, as in `/etc/fstab`, with commas between them. |

`Mount.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `path`, and is an error if there is no such thing.

### caravel.core.Sysctl

A kernel setting, now and after a restart.

This sets the value and writes `/etc/sysctl.d/zzz-caravel-1-<name>.conf`, which sets it again at
boot. `sysctl -a` lists the settings there are. One that belongs to a kernel module only exists
while that module is loaded. To have it set at boot as well, load the module with a file in
`/etc/modules-load.d`.

The files are read by alphabet, and the last one counts. The name puts those of Caravel after
nearly all others. If a file that comes even later, such as `zzzz.conf`, has another value for the setting,
that one counts after a restart, until the next run, and Caravel warns about it. `sysctl --system` reads `/etc/sysctl.conf`
last, so remove the setting there. The older `sysctl` of RHEL 8 and Ubuntu 22.04 also skips an empty
`value`, which a restart does apply.

Some settings change others. `net.ipv4.ip_forward` and those that end in `.all.forwarding` set
the forwarding of every interface, so declare them before the setting of a single interface. At
boot they also come first, as `zzz-caravel-0-<name>.conf`. For all others, the order at boot is
that of the alphabet, not of the manifest.

#### Examples

```lua
caravel.core.Sysctl{
  name  = "net.ipv4.ip_forward",
  value = 1,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Name of the setting, such as `"vm.swappiness"`. If a part of it has a dot, use slashes between the parts, as in `"net/ipv4/conf/eth0.100/forwarding"`. |
| `ensure` | "present", "absent" | Whether Caravel should set it. Defaults to `"present"`. `"absent"` removes the file; the value stays until the next restart, as the kernel does not say what the default was. After that it is the default, or what another file sets. |
| `value` | string or number | The value, such as `10` or `"1024 65000"`, written as the kernel shows it: `16`, not `"0x10"`. A number of 2^53 or more needs quotes, as Lua would round it. Required unless `ensure = "absent"`. |
| `owner` | string or number | Owner of the file. Left alone if not set. |
| `group` | string or number | Group of the file. Left alone if not set. |
| `mode` | string | Octal mode of the file. A new one gets `"0644"`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name, with dots between its parts. |
| `path` | string | The file that sets it when the system starts. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `value` | string | The value it has now; `nil` if it cannot be read. |

`Sysctl.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing.

### caravel.core.SelinuxLabel

The SELinux type of a file, or of a folder with everything in it.

SELinux decides by the type of a file who may use it. The policy that comes with the system has
the right types for the usual places, such as `/var/www`, and Caravel gives them to the files it
makes. This is for other places, such as a website in `/srv/site`. See
[SELinux](../guide/selinux.md) for how to find the type you need.

It adds a rule for the path, as `semanage fcontext` does, and changes the files that are there
now, as `restorecon` does. Files made later get the type of the folder they are made in. A file
that was moved here keeps the type it had, and the next run corrects it. For that, every run looks
at all the files.

Declare it before the files, so that they have the right type from the start. Of two folders
inside each other, the rule for the inner one counts there.

It needs `semanage`, from the package `policycoreutils-python-utils`, and a change takes some
seconds. Types that containers use, such as `container_file_t`, are left as they are on files
that have one, as `restorecon` does.

#### Examples

```lua
caravel.core.SelinuxLabel{
  path = "/srv/site",
  type = "httpd_sys_content_t",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** Absolute path of the file or folder. It does not have to exist yet. |
| `ensure` | "present", "absent" | Whether there should be a rule. Defaults to `"present"`. `"absent"` removes it, and gives the files the type that the policy has for them. |
| `type` | string | The type, such as `"httpd_sys_content_t"`. Required unless `ensure = "absent"`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `path` | string | The normalized path. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `type` | string | The type in the rule; `nil` if there is none. |

`SelinuxLabel.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `path`, and is an error if there is no such thing.

### caravel.core.SelinuxPort

The SELinux type of a network port.

SELinux decides by the type of a port which services may listen on it, and which may connect to
it. A web server may use those with the type `http_port_t`, such as 80, 443 and 8443. This gives
another port that type, as `semanage port` does. `semanage port -l` lists the types and ports that
there are.

It does not open the port in a firewall. It needs `semanage`, from the package
`policycoreutils-python-utils`, and a change takes some seconds.

#### Examples

```lua
caravel.core.SelinuxPort{
  port = 8081,
  type = "http_port_t",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `port` | number or string | **Required.** The port, such as `8081`, or a range such as `"8000-8010"`. |
| `protocol` | "tcp", "udp", "sctp", "dccp" | Protocol. Defaults to `"tcp"`. |
| `ensure` | "present", "absent" | Whether there should be a rule. Defaults to `"present"`. `"absent"` removes it, so that the type of the policy counts again. |
| `type` | string | The type, such as `"http_port_t"`. Required unless `ensure = "absent"`. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `port` | string | The port or range, such as `"8081"`. |
| `protocol` | string | The protocol. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `type` | string | The type in the rule; `nil` if there is none. |

`SelinuxPort.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `port` and `protocol`, and is an error if there is no such thing.

### caravel.core.SelinuxBoolean

A switch in the SELinux policy.

The policy that comes with the system has several hundred of these. Each allows something that is
not needed everywhere, such as `httpd_can_network_connect` for a web server that passes requests
on to another program. `getsebool -a` lists them all.

The switch changes now and stays that way after a restart, as with `setsebool -P`. A change takes
some seconds. See [SELinux](../guide/selinux.md) for how to find out which one you need.

#### Examples

```lua
caravel.core.SelinuxBoolean{
  name  = "httpd_can_network_connect",
  value = true,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Name of the switch, such as `"httpd_can_network_connect"`. |
| `value` | boolean | **Required.** `true` for on, `false` for off. |

#### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

#### Returns

| Property | Type | Description |
|---|---|---|
| `name` | string | The name. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `value` | boolean | Whether it is on now; `nil` if it cannot be read. |

`SelinuxBoolean.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing.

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

`Group.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing, so `ensure` is never `"absent"` in what it returns.

### caravel.core.User

A local user.

What is left out is not changed on an existing user, and is the system's default on a
new one. Without `password` a new user cannot log in with one.

If a group with the user's name exists it becomes the primary group; otherwise the
system's own rule applies, which is to create one.

#### Examples

```lua
caravel.core.User{
  name    = "blackbeard",
  comment = "Blackbeard Example",
  shell   = "/bin/bash",
  groups  = { "adm" },
}
```

Somebody who has left can keep the account, for the files that belong to it, without being able to log in:

```lua
caravel.core.User{
  name   = "mary",
  locked = true,
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `name` | string | **Required.** Login name. |
| `ensure` | "present", "absent" | Whether the user should exist. Defaults to `"present"`. Removing one who is logged in or has programs running fails. The system removes the group of the same name with it, if nobody else is in it. |
| `uid` | number | Numeric ID. Changing it also changes the owner of the files in the home directory, but not of any elsewhere. With `home` in the same step, that is the new directory. It fails while the user has programs running. |
| `group` | string | The user's one primary group, by name. New files that the user makes belong to it. It must exist. For all other groups, use `groups`. |
| `groups` | list of strings | Groups that the user is in besides the primary one, by name, such as `{ "sudo", "docker" }`. They must exist. Groups that are not listed are kept, unless `exact_groups` is set. |
| `exact_groups` | boolean | Remove the user from groups that are not in `groups`. |
| `comment` | string | Full name or description. |
| `home` | string | Home directory. Changing it on an existing user neither moves the files nor makes the new directory, so declare that with a `File`. It fails while the user has programs running. On RHEL 8, the directory it is in must exist. |
| `shell` | string | Login shell, such as `"/bin/bash"`. It must exist. |
| `password` | string | Hash of the password, such as from `openssl passwd -6`, never the password itself. `"!"` stops logins with a password. A hash can be guessed at by whoever reads it, so encrypt it with `caravel secrets`. It is not shown on screen or in reports. A lock that someone sets with `usermod -L` is a change of the hash, so the next run takes it away. |
| `expires` | string | The first day on which the user can no longer log in, such as `"2027-06-30"`, or `"never"`. It counts for every way to log in, also with an SSH key. Only an sshd with `UsePAM no`, which no supported system has by default, still lets the user in on that day. Sessions that are open stay open. |
| `locked` | boolean | Lock the account, so that nobody can log in to it, also not with an SSH key, which a lock of the password with `usermod -L` does not stop. The user's cron jobs stop too. Sessions and programs that are running go on. The password and the keys stay as they are, so with `false` they work again, until `expires` if that is set. The lock is an end date in 1970, as `usermod --expiredate 1` sets it. |
| `system` | boolean | Pick the ID from the range for system users, meant for services. Only used when creating the user. |
| `create_home` | boolean | Whether to create the home directory with a new user. Defaults to `true`, or `false` with `system`. A directory that is there already is left as it is, whoever owns it. |
| `remove_home` | boolean | With `ensure = "absent"`, delete the home directory with everything in it, and the mail. They are kept otherwise. It is an error if the directory is a link or belongs to someone else. |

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
| `gid` | number | Numeric ID of the primary group. |
| `group` | string | Primary group. |
| `groups` | list of strings | Other local groups the user is in. |
| `comment` | string | Full name or description. |
| `home` | string | Home directory. |
| `shell` | string | Login shell. |
| `expires` | string | The first day on which the user can no longer log in, or `"never"`. `nil` without root, and while it is locked. |
| `locked` | boolean | Whether the account is locked, as `locked` does it. `nil` without root. |

`User.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `name`, and is an error if there is no such thing, so `ensure` is never `"absent"` in what it returns.

### caravel.core.AuthorizedKey

SSH public keys that may log in as a user.

Keys go in the user's own `~/.ssh/authorized_keys`, which is created if needed, along
with `~/.ssh`. Set `path` to keep them elsewhere, which sshd must be told about with
`AuthorizedKeysFile`. The file belongs to the user, who can change it, unless `owner`
says otherwise: with `owner = "root"` and a directory of root's, only root can.

Keys that are not declared are left alone unless `exact` is set. A declared key replaces
a line with the same key but other options or another comment, so a key is in the file only
once. The key of a certificate authority is the exception: with the option `cert-authority`, it can be there several
times with other options, such as other `principals`. So when you change those options, the old line stays,
unless `exact` is set or you remove it with `ensure = "absent"`.

sshd ignores the file if somebody else than the user or root owns it or a directory it is in, and if others
can write to one of those. It looks at the directories up to the home directory, or all of them if the file is
elsewhere. On Debian and Ubuntu, a group that only the user is in may write. Caravel warns if that is so. The warning does not apply if you set `StrictModes no`.

On Debian and Ubuntu, sshd also reads `~/.ssh/authorized_keys2`. With `exact` and without a `path`, Caravel deletes
that file, as the keys in it could log in too.

#### Examples

```lua
caravel.core.AuthorizedKey{
  user  = "blackbeard",
  path  = "/etc/ssh/keys/blackbeard",
  owner = "root",
  key   = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g blackbeard@laptop",
}
```

#### Parameters

| Name | Type | Description |
|---|---|---|
| `user` | string | **Required.** User the keys log in as. Must exist, except to remove keys. If the user is gone and the home directory was kept, its keys are only removed if `path` is set. |
| `key` | string or list of strings | **Required.** The key, as in a `.pub` file, or a list of several. Options such as `from="10.0.0.0/8"` can come first. |
| `path` | string | Absolute path of the file, instead of the one in the user's home directory. Its directory must exist. |
| `owner` | string or number | User who owns the file, and so can change it. Defaults to `user`. |
| `group` | string or number | Group of the file. Defaults to the user's own group, and is left alone if someone else is the `owner`. |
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
| `keys` | list of strings | All keys in the file, as they are there, also those that Caravel does not manage. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
| `path` | string | The file that holds the keys; `nil` if the user does not exist and no path is set. |

`AuthorizedKey.get{ ... }` returns the same properties, apart from `changed`, and manages nothing. It takes only `user` and `path`, and is an error if there is no such thing.

<!-- END GENERATED -->

## Facts

The global `facts` holds system information, for example `facts.os.id` (`"debian"`,
`"ubuntu"`, `"rhel"`, `"rocky"`), `facts.os.family` (`"debian"`, `"redhat"`),
`facts.os.version_major` (a string: compare it with `"9"`, as `== 9` is never true),
`facts.kernel.arch`, `facts.network.hostname`, `facts.network.default_ipv4.address`, `facts.system.package_manager`. Unknown values are
`nil`. Reading a section that could not be gathered stops the run and says why.
Files in `/etc/caravel/facts.d` (YAML, JSON or programs that print either) add custom
facts beside these, such as `facts.pp_role`; one a host does not have is `nil`.
`caravel apply --report` includes all of them.

A project for both families puts what differs in `if facts.os.family == "debian" then ... else ... end`, above all each
`PackageRepo`, as apt needs `suites` and dnf refuses them. `caravel validate` does not find that mistake; `--check` on a host does.

## Example

```lua
local core = caravel.core
-- Facts choose what differs between hosts.
local vim = if facts.os.family == "redhat" then "vim-enhanced" else "vim"
core.Package{
  name = vim,
}

core.Package{
  name = "nginx",
}

local conf = core.File{
  path    = "/etc/nginx/conf.d/status.conf",
  content = "server { listen 8080; location / { return 200 'ok'; } }\n",
  mode    = "0644",
}

core.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

## Run reports

`--report <file>` writes JSON, and `--output json` prints it to standard output: `status` is
`unchanged`, `changed`, `would_change`, `failed` or `skipped`; `error` explains a failure;
`resources[]` lists each declaration with `type`, `name`, `line`, `status`, `changes[]`
(`property`, `item`, `old`, `new`) and `error`. File content appears only as SHA-256. Command
text and error output are recorded unless the resource sets `sensitive`.
