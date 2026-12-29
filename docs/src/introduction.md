# The Caravel Book

Caravel is a configuration management tool for Linux servers. A **manifest** declares the state of a host: its packages, files, services
and users. `caravel apply` compares the host with the manifest and changes what differs. The agent does the same on a schedule.

Caravel is a single program, written in Rust. Manifests are written in [Luau](https://luau.org), a dialect of Lua.

## Example

The file `init.cvl`:

```lua,ignore
local cvl = caravel.core

cvl.Package{ name = "nginx" }

local conf = cvl.File{
  path = "/etc/nginx/conf.d/runbooks.conf",
  source = "files/runbooks.conf",
}

cvl.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
  restart_if = { conf.changed },
}
```

The first run installs and starts nginx:

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.5.0)
changed: Package nginx (installed)
changed: File /etc/nginx/conf.d/runbooks.conf (created)
changed: Service nginx (started)
3 resources: 3 changed in 5.3 s
```

The second run finds nothing to do:

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.5.0)
3 resources: 3 unchanged, 0 changed in 27 ms
```

If someone edits the file and stops the service, the next run undoes both:

```text
$ sudo caravel apply . --diff
applying init.cvl on web1 (Debian 13, caravel 0.5.0)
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
- The first failure stops the run.
- A resource that is already as declared is not touched. A manifest with 500 unchanged files takes about 25 ms.
- `--check` reports what would change and changes nothing. `--diff` shows the lines.
- `caravel validate` finds mistakes in a manifest without applying it. It needs no root and no server:

  ```text
  $ caravel validate
  error: Service nginx at init.cvl:10: unknown field `enabled`, expected one of `name`, `ensure`, `enable`, `reload_if`, `restart_if`
  ```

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
| [Server](server/introduction.md) | Optional. Collects facts and reports from all hosts, shows them in a web GUI, and can keep your modules |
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

Not built yet: running commands across hosts, and applying manifests from the server.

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

New to Caravel? Read in order: [Installation](guide/installation.md),
[your first manifest](guide/first-manifest.md),
[the manifest language](guide/language.md), then **The complete Caravel guide**, which is the first eight tutorials. They assume you can open a
terminal and edit a text file, and explain the rest as it comes up. You do not need to know
Lua, or to have used a tool like this before.

### The complete Caravel guide

Its eight parts build on each other, from one small web server to several servers that follow your code. You need only machines that you can throw away:

| Tutorial | What you have at the end |
|---|---|
| [1: A small web server](guide/tutorial.md) | One manifest that sets up nginx and a page |
| [2: From one file to a project](guide/tutorial-project.md) | A project with data, templates, profiles and a role, in git |
| [3: Keeping a secret](guide/tutorial-secrets.md) | An encrypted password in that project |
| [4: Let the agent do it](guide/tutorial-agent.md) | A machine that follows your code by itself. This one also stands alone |
| [5: Several servers](guide/tutorial-servers.md) | Two web servers that follow one git repository |
| [6: A second role](guide/tutorial-roles.md) | A load balancer that knows the web servers |
| [7: Secrets for several servers](guide/tutorial-shared-secrets.md) | Secrets for a group and for one server, and a plan for a break-in |
| [8: Day to day](guide/tutorial-operations.md) | Practice in adding servers, trying changes and taking them back |

### Other tutorials

These stand alone:

| Tutorial | What it is about |
|---|---|
| [Your first module](guide/tutorial-module.md) | Code that you want to use in several places |
| [A module in Rust](guide/tutorial-rust-module.md) | What the built-in resources cannot do. It takes more experience |
| [Checking on your computer](guide/tutorial-checking.md) | Finding mistakes before the code goes anywhere |
| [Checking with GitHub Actions](guide/tutorial-ci.md) | Checking every change on GitHub, and deploying what is merged |

### The rest of the book

The groups **Writing manifests**, **Running Caravel** and **Modules** explain one subject per page.
The [server](server/introduction.md) has a menu of its own: choose **Caravel server** above the menu.
[When something goes wrong](guide/troubleshooting.md) explains common errors. The
**Reference** lists every command, resource, fact and file format. It is generated from the
source code.
