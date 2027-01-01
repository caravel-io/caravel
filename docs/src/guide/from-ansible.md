# Coming from Ansible

This page begins with what works differently in Caravel, and what you write in place of the keywords and modules of a task. After that come the features of Ansible that Caravel does not have, each with a way to get
a similar result. The names of commands and features are in [a table of their own](other-tools.md#names-in-puppet-ansible-and-caravel).

## What is different

- **Caravel acts on the machine that it runs on.** Nothing is pushed over SSH. Each host needs the program and the code: see [Inventory](#inventory).
- **Code is a program, not YAML.** A manifest is ordinary Luau, so there are no keywords for conditions, loops and variables.
  If you know Python: lists count from 1, "not equal" is `~=`, and a new variable needs `local`. [The language](language.md) has the rest.
- **A rescued failure is still a failure.** `caravel.try` is a `block` with `rescue` and `always`, but the run ends as failed after it,
  unless it has `go_on = true`. See [Handling failures](failures.md).

## Tasks and their equivalents

What is written in a task has these equivalents:

| Ansible | Caravel |
|---|---|
| `when: x` | `if x then ... end` |
| `loop: "{{ users }}"` | `for _, user in ipairs(users) do ... end` |
| `set_fact`, `vars` | `local name = value` |
| `register: x`, then `x.changed` or `x.stdout` | `local x = ...`, then `x.changed` or `x.stdout` |
| A command with `register`, only to decide about the next task | `unless`, `onlyif` or `creates` on the [`Exec`](resources.md#commands-with-exec) itself |
| `changed_when: false` | A guard. An `Exec` that runs always counts as a change |
| `failed_when: x.rc not in [0, 1]` | `returns = { 0, 1 }` |
| `ignore_errors` | [`caravel.try`](failures.md#continue-after-a-failure-with-go_on) with `go_on = true`. For a single command, end it with `\|\| true` |
| `block` with `rescue` or `always` | [`caravel.try`](failures.md) with `run`, `on_failure` and `always` |
| `ansible_failed_result.msg`, `ansible_failed_task.name` | `failure.message` and `failure.resource` in `on_failure` |
| `retries`, `until`, `delay` | `tries` and `delay` of `Exec` |
| `assert`, `fail` | `assert(condition, "message")`, `error("message")` |
| `notify` and a handler | `reload_if` or `restart_if` on the [`Service`](reacting.md), or `on_change` on the resource that changes. A reload that a failed run did not get to is done in the next run |
| `meta: flush_handlers` | `reload_if` or `restart_if` on the [`Service`](reacting.md) |
| `become_user` | `user` of an [`Exec`](../reference/exec.md). Everything else runs as root |
| `import_role`, `include_tasks` | `require("manifests/profile/web")`: see [Roles and profiles](roles.md) |
| `script`, or a module in Python | The script stays as it is: see [Run a script](#run-a-script) |
| `debug` | `print(...)` |
| `stat` | [`File.get`](handles.md#read-something-without-managing-it), which stops the run if the file is not there. To ask whether it exists, see [below](#ask-whether-a-file-exists) |
| `group_vars` and `host_vars`, and which one wins | Data files, in [layers](data.md#data-in-layers) that you put in order yourself. You can keep your YAML: see [Use your YAML files](#use-your-yaml-files) |
| `-e port=8080` | Not there. The value goes in [`data`](data.md). In `caravel apply`, `-e` runs code |
| `wait_for` | An `Exec` that tests it, with `tries` and `delay` |
| `get_url` | `File` with an `https://` address as [`source`](resources.md#files) |
| `unarchive` | [`Archive`](../reference/archive.md) |
| `apt_repository`, `yum_repository` | [`PackageRepo`](../reference/packagerepo.md), one declaration for each family |
| `lineinfile` | [`FileLine`](../reference/fileline.md) |
| `blockinfile`, `ini_file` | [`FileBlock`](../reference/extras/fileblock.md) and [`IniSetting`](../reference/extras/inisetting.md) of the extras |
| `systemd: daemon_reload` | Nothing. `Service` does it when a unit file changed |

Templates are converted by hand: the [Templates](templates.md) guide has what to replace, under [Converting from Jinja](templates.md#converting-from-jinja). Values that were
encrypted with Ansible Vault are decrypted with `ansible-vault`, and [encrypted again](secrets.md) with Caravel.

Custom facts move from `/etc/ansible/facts.d` to [`/etc/caravel/facts.d`](facts.md#custom-facts). The name of the file is not part of
the name of the fact: `ansible_local.site.rack`, from the file `site.fact`, becomes `facts.rack`. A file must end in `.json` or `.yaml` instead
of `.fact`, unless it is a program. The INI format of Ansible is not read. Facts are gathered once, when the run begins.

## Ask whether a file exists

With `stat`, a playbook finds out whether a file exists, and goes on either way. In Caravel, the folder that the file is in has a list of the names in it:

```lua
local opt = caravel.core.File.get{
  path = "/opt",
}

if table.find(opt.files or {}, "shop") then
  print("/opt/shop is there")
end
```

The `or {}` is for [`caravel validate`](linting.md#unknown-values-in-lint-and-validate), which does not look at the system and so has no list.

To run a command only if a file is missing, `creates` of an [`Exec`](resources.md#commands-with-exec) is simpler.

## Use your YAML files

Variables can stay in YAML. Copy the file into the project, such as to `data/common.yaml`, and decode it where you need it:

```yaml
http_port: 8080
admins:
  - mary
  - francis
```

```lua,ignore
local common = caravel.yaml.decode(caravel.read("data/common.yaml"))

for _, admin in ipairs(common.admins) do
  print(admin, common.http_port)
end
```

Caravel does not fill in `{{ ... }}`, as that belongs to Jinja. It stays ordinary text, so replace it by code.

## Run a script

A script that you have, in Python or anything else, need not be rewritten. Keep it in `files/`, put it on the host with `File`, and run it with `Exec`. The host needs Python itself, which is a `Package`:

```lua,ignore
caravel.core.Package{
  name = "python3",
}
local script = caravel.core.File{
  path   = "/usr/local/sbin/sync-dns.py",
  source = "files/sync-dns.py",
  mode   = "0755",
}
caravel.core.Exec{
  command = script.path,
  unless  = `{script.path} --check`,
}
```

Without `unless`, it would run every time and count as a change every time. Here, the script has an option `--check` that succeeds if there is nothing to do. If your script has none, `creates` can name a file
that it makes, or you can leave such work to a [`Timer`](../reference/timer.md).

## Inventory

An inventory lists the hosts, and Ansible connects to each of them. In Caravel, each host gets the code itself, and has the manifest of its role in its settings:

```sh
sudo caravel config set source.git https://github.com/example/my-config manifest manifests/role/web.cvl
sudo caravel agent install
```

From then on, its [agent](agent.md) applies every commit. [Tutorial 5](tutorial-servers.md) sets up two servers like this. What a host needs to know about others, such as their addresses, is
a list in `data`, such as the [list of servers](tutorial-servers.md#step-6-add-the-first-server) in that tutorial.

## Ad hoc commands

`ansible web -a uptime` runs a command on a group of hosts. With a [Caravel server](../server/introduction.md), this does the same for all hosts whose name begins with `web`:

```sh
sudo caravel-server command run uptime --hosts 'web*'
```

See [Commands on hosts](../server/commands.md). Without a server, you log in over SSH. To use a single resource on a host, without a manifest, give the code to `caravel apply -e`:

```sh
sudo caravel apply -e '
caravel.core.Service{
  name   = "nginx",
  ensure = "restarted",
}'
```

## Limit

`--limit web1` runs a playbook on only some of its hosts. In Caravel, you start the run on the host itself:

```sh
ssh web1 sudo caravel agent once
```

The other hosts get the same code at their next run. To keep a change away from them, put it in a branch, as in [the next section](#serial).

## Serial

With `serial`, a playbook changes a few hosts at a time, and stops if they fail. In Caravel, you can try a change on one host before the others get it. Push it to a branch, and have that host use the branch for one run:

```sh
ssh web1 sudo caravel agent once --branch new-nginx
```

If all is well, merge the branch, and the other hosts follow. [Tutorial 8](tutorial-operations.md#step-4-try-a-change-on-one-server-first) goes through it. There is no good way to change the hosts in batches, where each batch
waits for the one before it: after the merge, each agent applies the change at its own next run.

## Tags

`--tags ntp` runs only the tasks with that tag. In Caravel, you name the manifest with the part that you want. A [profile](roles.md) is a manifest too, and does not need the others:

```sh
sudo caravel apply manifests/profile/ntp.cvl
```

## Run once

`run_once` has only one host of a group do something, such as preparing a database. In Caravel, all hosts run the same code, so the code says which one it is:

```lua,ignore
if facts.network.hostname == "web1" then
  caravel.core.Exec{
    command = "/opt/shop/bin/prepare-database",
    creates = "/opt/shop/prepared",
  }
end
```

See [Commands with `Exec`](resources.md#commands-with-exec).

## Delegate to

`delegate_to` does one step of a task list on another host, such as taking a web server out of the load balancer before it is updated. There is no good way to do this in Caravel, as a run never acts on another
machine. What should always be true on the other host goes in its own [role](roles.md), which can read the same data. For example, the load balancer can leave out the servers that have `paused = true` in `data/servers.cvl`:

```lua,ignore
local active = {}
for _, server in ipairs(require("data/servers")) do
  if not server.paused then
    table.insert(active, server.name)
  end
end
```

## Variables of other hosts

`hostvars['web2']` has the variables and facts of another host. In Caravel, every host has the whole project, so it can read the data file of another one:

```lua,ignore
local web2 = require("data/web2")

print(web2.port)
```

Secrets in that file only open on the hosts that [may read them](secrets.md#access-to-secrets). There is no way to get the facts of another host in a manifest.

## Questions before a run

`vars_prompt` asks for a value when a playbook starts. Caravel never asks anything during a run, as there is nobody to answer when the agent runs. The value goes in [`data`](data.md), and a password goes there encrypted:

```sh
caravel secrets edit data/web1.cvl
```

## Start at a task

`--start-at-task` goes on where an earlier run failed. Caravel has no option for that. Correct the mistake, and apply the whole manifest again: what is done already is `unchanged`, and takes little time.

Puppet is a trademark of Perforce, and Ansible is a trademark of Red Hat. Caravel is not affiliated with or endorsed by either.
