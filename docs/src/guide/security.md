# Security

This page is for whoever has to approve Caravel for their servers, or decides who gets access to what.

To report a vulnerability, follow [SECURITY.md](https://github.com/caravel-io/caravel/blob/main/SECURITY.md) and do not open a public issue.

## Who can do what

Caravel trusts the code that it is given, so access to the code counts as much as access to the hosts.

| Who | What they can do |
|---|---|
| Whoever can push to the branch that your hosts apply | Anything, as root, on all of these hosts |
| The authors of the [modules](using-modules.md) in your project | The same, in the versions that you chose. `Caravel.lock` has the exact commit, so a new version only comes with a change in your project |
| Whoever can read the repository | Read all of the code and data, except the [encrypted secrets](secrets.md) |
| An admin in `secrets.toml`, who need not be an admin of a Caravel server | Read every secret of the project, and give access to others |
| `root` on a host | Anything on that host, and read the code and the secrets that this host can read. Not the secrets of other hosts, unless they are shared with this one or all hosts have [one key](secrets.md#one-key-for-all-hosts) |
| Other users on a host | See the settings in `config.toml`, and the status of the agent: when it ran, how many resources changed, and where the code comes from. Not the code, the reports, old versions of files, or the key |
| Whoever may run `sudo caravel apply` with a manifest of their choice | Anything on that host. [Root and sudo](running-safely.md#root-and-sudo) shows how to allow only one project |
| An admin of your [Caravel server](../server/introduction.md), if you have one, or whoever breaks into it | Run commands as root on every host that joined it, unless the host has turned that off |

[Secrets without a secrets server](secrets-without-a-server.md#who-can-do-what) has the same table for secrets in more detail.

## Changes to the code

The agent applies the newest commit of the branch. It does not check who made that commit or whether it is signed, so whoever can push is root on every host that follows the branch. That is by design: the place to
decide who may change your servers is the repository.

So protect the branch, and have each change reviewed by somebody else before it gets there. The hosts only have to read the repository, so give each of them a key that cannot write, as in
[Tutorial 5](tutorial-servers.md).

On the host, only root should be able to change the code. [Files that the agent refuses](agent.md#files-that-the-agent-refuses) has what is checked, and [Code that runs as root](running-safely.md#code-that-runs-as-root) what is up to you.

## What runs as root

- **The agent** is a service of systemd, `caravel-agent.service`, and runs as root. So does everything that it starts, such as `apt-get`, `systemctl`, `git`, and the commands in your code.
- **`caravel apply`** runs as whoever starts it. With `sudo`, that is root.
- **Modules in Rust** are programs of their own, which run as the same user as Caravel. They are [not in a sandbox](modules-as-programs.md#caravel-checks-what-a-module-answers).
- **Custom facts** can be programs too. They also run with `--check`, and Caravel skips one that [somebody else could change](facts.md#custom-facts).

An [`Exec`](../reference/exec.md) can run its command as another user, with `user`. Writing code and checking it with `caravel lint` needs no root.

## Connections

The agent does not listen on any port. All connections begin at the host:

| To | When |
|---|---|
| The git server with your code | Before each run of the agent, if its settings have a [`[source]`](agent.md#get-the-code-from-git) |
| The place that a [module](using-modules.md#access-of-hosts-to-modules) comes from | When the host does not have that version yet |
| The mirrors of your packages | When [`Package`](../reference/package.md) has to install something or refresh the index. apt or dnf makes this connection |
| The addresses in your code | When a [`File`](../reference/file.md), [`Archive`](../reference/archive.md), [`Package`](../reference/package.md), [`PackageRepo`](../reference/packagerepo.md) or [`GitRepo`](../reference/gitrepo.md) has one |
| Your Caravel server, on port 9140 | If the host has [joined one](../server/hosts.md): one connection that stays open, and others for reports, and for modules and versions of Caravel that are kept there |

Commands in your code can connect to anything. Caravel sends nothing to its authors, and does not look for new versions by itself.

## Releases

The packages of a release are signed. [Installation](installation.md) shows how to check the signature by hand, and hosts that get [new versions from a Caravel server](../server/versions.md) check it by themselves.

## What is recorded

| Where | What | Who can read it | How long |
|---|---|---|---|
| The journal, `journalctl -u caravel-agent` | What each run of the service printed | Whoever can read the system's journal | As the journal is set up |
| `/var/lib/caravel/state/reports` | A [report](../reference/report.md) of each run without `--check`, by the agent or by hand, with the name of the person who started it | root | [90 days](running-safely.md#reports-of-earlier-runs), and at most 5000 reports |
| `/var/lib/caravel/report.json` | The report of the agent's last run | root | Until the next run |
| `/var/lib/caravel/state/history` | [Old versions](history.md) of the files that Caravel changed, secrets included | root | 90 days, and at most 1 GB |
| `/var/lib/caravel/state/last-run.json` | The short status of the agent | Every user | Until the next run |

Reports have no content of files, and no secrets that Caravel decrypted. They do have commands, error messages and facts, so a password that is written in a command ends up in them. See
[Secrets in output and reports](secrets.md#secrets-in-output-and-reports).

## With a Caravel server

A host that has joined a server sends it the reports and the list of installed packages, and runs commands as root that the admins of the server send. So whoever controls the server is root on these hosts. You can
[turn commands off](../server/commands.md#turn-commands-off) on a host, and the server cannot change that.

[Accounts and the audit log](../server/access.md) explains who can have access to the server, and what it records about them. [Trusting a server you've never met](../server/trusting-a-server.md) explains how a host and a server know each other.
