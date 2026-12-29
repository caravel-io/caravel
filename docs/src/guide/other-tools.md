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

## What it is called here

| Puppet | Ansible | Caravel |
|---|---|---|
| `puppet apply` | `ansible-playbook` | [`caravel apply`](first-manifest.md) |
| `--noop` | `--check` | [`--check`](running-safely.md) |
| `puppet agent` | `ansible-pull` with cron | [`caravel agent`](agent.md) |
| Environment | Branch of your repository | [`branch`](agent.md#get-the-code-from-git) in the settings of the agent |
| `notify`, `subscribe` | `notify` and handlers | [`on_change`](reacting.md) |
| `exec` with `refreshonly` | A handler with `command` | [`Exec` with `on_demand`](reacting.md#running-a-command) |
| `creates`, `unless`, `onlyif` | `creates`, `removes`, `when` | [`creates`, `unless`, `onlyif`](resources.md#commands) |
| `package { ['curl', 'jq']: }` | `name: [curl, jq]` | [`Package{ names = { "curl", "jq" } }`](resources.md#packages) |
| `File { owner => ... }`, resource defaults | `module_defaults` | [`File.with{ ... }`](resources.md#defaults) |
| Facter, external facts | Facts, `facts.d` | [`facts`, `facts.d`](facts.md) |
| Hiera | `group_vars`, `host_vars` | [Luau files in `data`](secrets.md#data-is-just-lua), chosen by facts |
| hiera-eyaml | Ansible Vault | [Encrypted values](secrets.md), which each host opens with a key of its own |
| ERB or EPP | Jinja2 | [Templates in Luau](templates.md) |
| Class | Role | [A profile](roles.md): a file that you `require` |
| Defined type | A role that you include with variables | [A module in Luau](modules.md#writing-a-module) |
| Type and provider in Ruby | Module in Python | [A module in Rust](modules.md#writing-a-module-in-rust) |
| `Puppetfile` | `requirements.yml` | [`[dependencies]`](modules.md#using-a-module-from-git) in `Caravel.toml` |
| Filebucket | `backup: true` | [`caravel history`](history.md) |
| PuppetDB, for facts and reports | | [`caravel-server`](../server/introduction.md), which only collects and shows them |
