# Coming from other tools

If you know Puppet or Ansible, you know the idea already: you declare resources, and applying them twice changes nothing the second
time. This page has what is different, and then a table with the names of things.

## From Puppet

- **There is no catalog.** The code runs on the host, and each resource is applied when the code reaches
  it. The order in the file is the order of the run, so there is no `require` or `before` between
  resources.
- **The first failure stops the run.** Puppet skips what depends on the failed resource and does the
  rest.
- **The agent needs no server.** It applies a file on the host, or gets the code from git itself.
- **A host does not know what other hosts declared.** There are no exported resources. What hosts need to
  know about each other goes in the data of the project.

## From Ansible

- **Caravel acts on the machine that it runs on.** There is no inventory, and nothing is pushed over SSH.
  Each host needs the program and the code.
- **There are no tags.** To apply only a part of your code, write a manifest with that part.
- **Code is a program, not YAML.** A manifest is ordinary Luau, so there are no keywords for conditions, loops and variables.
- **A rescued failure is still a failure.** `caravel.try` is a `block` with `rescue` and `always`, but the run ends as failed after it,
  unless it has `go_on = true`. See [Handling failures](failures.md).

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
| `delegate_to`, `run_once`, `serial` | Not there, as a host only knows itself |
| `meta: flush_handlers` | `reload_if` or `restart_if` on the [`Service`](reacting.md) |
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

## Names in Puppet, Ansible and Caravel

| Puppet | Ansible | Caravel |
|---|---|---|
| `puppet apply` | `ansible-playbook` | [`caravel apply`](first-manifest.md) |
| `--noop` | `--check` | [`--check`](running-safely.md) |
| `puppet agent` | `ansible-pull` with cron | [`caravel agent`](agent.md) |
| Environment | Branch of your repository | [`branch`](agent.md#get-the-code-from-git) in the settings of the agent |
| `notify`, `subscribe` | `notify` and handlers | [`on_change`](reacting.md) |
| `exec` with `refreshonly` | A handler with `command` | [`Exec` with `on_demand`](reacting.md#run-a-command-after-a-change) |
| `creates`, `unless`, `onlyif` | `creates`, `removes`, `when` | [`creates`, `unless`, `onlyif`](resources.md#commands-with-exec) |
| `package { ['curl', 'jq']: }` | `name: [curl, jq]` | [`Package{ name = { "curl", "jq" } }`](resources.md#packages) |
| `File { owner => ... }`, resource defaults | `module_defaults` | [`File.with{ ... }`](resources.md#defaults) |
| Facter, external facts | Facts, `facts.d` | [`facts`, `facts.d`](facts.md) |
| Hiera | `group_vars`, `host_vars` | [Luau files in `data`](data.md#data-files), chosen by facts |
| hiera-eyaml | Ansible Vault | [Encrypted values](secrets.md), which each host opens with a key of its own |
| ERB or EPP | Jinja2 | [Templates in Luau](templates.md) |
| Class | Role | [A profile](roles.md): a file that you `require` |
| Defined type | A role that you include with variables | [A module in Luau](modules.md#writing-a-module) |
| Type and provider in Ruby | Module in Python | [A module in Rust](modules.md#writing-a-module-in-rust) |
| `Puppetfile` | `requirements.yml` | [`[dependencies]`](modules.md#using-a-module-from-git) in `Caravel.toml` |
| Filebucket | `backup: true` | [`caravel history`](history.md) |
| PuppetDB, for facts and reports | | [`caravel-server`](../server/introduction.md), which only collects and shows them |
