# Coming from other tools

If you know Puppet or Ansible, you know the idea already: you declare resources, and applying them twice changes nothing the second
time. These pages explain what is different, and how to do what Caravel has no feature for:

- [Coming from Puppet](from-puppet.md)
- [Coming from Ansible](from-ansible.md)
- [Coming from scripts](from-scripts.md), in the shell or in Python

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
| Hiera | `group_vars`, `host_vars` | [Luau files in `data`](data.md#data-in-layers), chosen by facts |
| hiera-eyaml | Ansible Vault | [Encrypted values](secrets.md), which each host opens with a key of its own |
| ERB or EPP | Jinja2 | [Templates in Luau](templates.md) |
| `node` definition | Groups of the inventory in a playbook | [The manifest of a role](roles.md#apply-a-role), which is set on each host |
| Class | Role | [A profile](roles.md): a file that you `require` |
| Defined type | A role that you include with variables | [A module in Luau](modules.md#writing-a-module) |
| Type and provider in Ruby | Module in Python | [A module in Rust](modules.md#writing-a-module-in-rust) |
| `Puppetfile` | `requirements.yml` | [`[dependencies]`](using-modules.md#add-a-module-from-git) in `Caravel.toml` |
| Filebucket | `backup: true` | [`caravel history`](history.md) |
| PuppetDB, for facts and reports | | [`caravel-server`](../server/introduction.md), which only collects and shows them |

Puppet is a trademark of Perforce, and Ansible is a trademark of Red Hat. Caravel is not affiliated with or endorsed by either.
