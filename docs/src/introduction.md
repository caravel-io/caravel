# The Caravel Book

Caravel is a configuration management tool for Linux servers. A **manifest** declares the state of a host: its packages, files, services
and users. `caravel apply` compares the host with the manifest and changes what differs. The agent does the same on a schedule.

Caravel is a single program, written in Rust. Manifests are written in [Luau](https://luau.org), a dialect of Lua.

## Example

The file `init.cvl`:

```lua,ignore
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}

local conf = cvl.File{
  path   = "/etc/nginx/conf.d/runbooks.conf",
  source = "files/runbooks.conf",
}

cvl.Service{
  name       = "nginx",
  ensure     = "running",
  enable     = true,
  restart_if = { conf.changed },
}
```

The first run installs and starts nginx:

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Package nginx (installed)
changed: File /etc/nginx/conf.d/runbooks.conf (created)
changed: Service nginx (started)
3 resources: 3 changed in 5.3 s
```

The second run finds nothing to do:

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
3 resources: 3 unchanged, 0 changed in 27 ms
```

If someone edits the file and stops the service, the next run undoes both:

```text
$ sudo caravel apply . --diff
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
--- /etc/nginx/conf.d/runbooks.conf
+++ /etc/nginx/conf.d/runbooks.conf
@@ -1,4 +1,4 @@
 server {
-  listen 80;
+  listen 8080;
   root /opt/runbooks;
 }
changed: File /etc/nginx/conf.d/runbooks.conf (content)
changed: Service nginx (started)
3 resources: 1 unchanged, 2 changed in 1.1 s
```

The version that was replaced is kept. `caravel history` lists and restores it.

## How it works

- A manifest runs on the host that it configures, from top to bottom. Each resource is applied when the code reaches it.
- A declaration returns a handle. Later lines can read from it what happened, such as `conf.changed`.
- The first failure stops the run. See [Handling failures](guide/failures.md).
- A resource that is already as declared is not touched. A manifest with 500 unchanged files takes about 25 ms.
- `--check` reports what would change and changes nothing. `--diff` shows the lines.
- `caravel lint` finds mistakes in the code without applying it. It needs no root and no server:

  ```text
  $ caravel lint
  error: Service nginx at init.cvl:12: unknown field `enabled`, expected one of `name`, `ensure`, `enable`, `reload_if`, `restart_if`
  ```
- `caravel validate` checks that the code works on each of your hosts, by the facts that they sent to the [server](server/validate.md).

## Components

| Component | Purpose |
|---|---|
| [Resources](guide/resources.md) | Files, packages, services, users, SSH keys, schedules, mounts, kernel settings, SELinux and commands |
| [Facts](guide/facts.md) | What is known about the host, for use in manifests |
| [Templates](guide/templates.md) | Files with values filled in |
| [Secrets](guide/secrets.md) | Encrypted values in the repository. Each host can decrypt only its own |
| [Modules](guide/modules.md) | Resources of your own, in Luau or Rust, from a folder or from git |
| [Agent](guide/agent.md) | Gets the code from git and applies it on a schedule, 30 minutes by default. If git cannot be reached or refuses, it applies the last code that it got |
| [History](guide/history.md) | Old versions of the files that Caravel replaced or deleted |
| [Reports](reference/report.md) | The result of each run, as JSON |
| [Server](server/introduction.md) | Optional. Collects facts and reports from all hosts, shows them in a web GUI, runs commands on hosts, and can keep your modules |
| [Editor support](guide/editor.md) | Completion, documentation and errors in Neovim |

## Supported systems

| System | Versions |
|---|---|
| Debian | 12, 13 |
| Ubuntu | 22.04, 24.04, 26.04 |
| RHEL and rebuilds | 8, 9, 10. Tested on Rocky Linux |

On Linux, systemd is needed. Containers work, but Caravel is made for servers that are kept for years.

## Status

Caravel is in early development. Manifests and settings may have to be changed for a new version.

Not built yet: applying manifests from the server.

Most of the code was written by an AI, and two people decided what it does: see [How Caravel was made with AI](guide/ai-statement.md).

This book describes the latest release. `caravel --version` shows which version you have. The
[release notes](https://github.com/caravel-io/caravel/releases) list the changes in each.

If you know Puppet or Ansible, see [Coming from other tools](guide/other-tools.md).

## Terms

| Word | Meaning |
|---|---|
| Host | A machine that Caravel sets up |
| Manifest | A file ending in `.cvl` that describes a host |
| Resource | One thing to manage, such as a file, a package, a service or a user |
| Fact | Something Caravel knows about the host, such as its operating system |
| Handle | What a declaration gives back, so later lines can refer to it |
| Project | A directory of manifests, templates and data used together |

## How to read this book

New to Caravel? Do these in order:

1. [Install it](guide/installation.md), or get a container to practice in.
2. [Write your first manifest](guide/first-manifest.md), which takes five minutes.
3. Follow [The Caravel guide](guide/caravel-guide.md): eight tutorials that take you from one small web server to several servers that follow your code.

They assume you can open a terminal and edit a text file, and explain the rest as it comes up. You do not need to know
Lua, or to have used a tool like this before.

If you know Puppet or Ansible, [Coming from other tools](guide/other-tools.md) compares them with Caravel.

### The rest of the book

**Writing manifests** and **Running Caravel** explain one subject per page. **Modules** is for code that you want to use in several places. It begins with a
tutorial, [Your first module](guide/tutorial-module.md). **CI/CD** shows how to find mistakes
[before the code goes anywhere](guide/tutorial-checking.md), and how to have [GitHub check every change](guide/tutorial-ci.md).

The [server](server/introduction.md) has a menu of its own: choose **Caravel server** above the menu.
[When something goes wrong](guide/troubleshooting.md) explains common errors. The
**Reference** lists every command, resource, fact and file format. It is generated from the
source code. How Caravel itself is put together is in the repository, as
[diagrams](https://github.com/caravel-io/caravel/blob/main/docs/dev/DIAGRAMS.md).
