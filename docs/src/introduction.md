# The Caravel Book

Caravel sets up computers from code. You describe how a machine should be, in a text file
called a **manifest**, and `caravel apply` makes it so.

```lua
caravel.core.Package{ name = "nginx" }
caravel.core.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
}
```

This says: the nginx package is installed, and its service is running and starts at boot.
Run it on a new machine and Caravel installs and starts nginx. Run it again and nothing
happens, because everything is already as described.

## Why not a shell script?

A script lists steps. Run it twice and it may fail, or add the same line to a file twice.
A manifest describes the result, so you can:

- **apply it as often as you like**: only what is wrong gets fixed;
- **preview it**: `--check` shows what would change and changes nothing;
- **keep it in Git**: the setup of your machines is written down, reviewed and repeatable.

If you know Puppet or Ansible, the idea is the same. Manifests are written in
[Luau](https://luau.org), a small and fast dialect of Lua, and run from top to bottom. Each
resource takes effect as it is reached, so you can use loops, conditions and the results
of earlier steps.

## Words you will meet

| Word | Meaning |
|---|---|
| Host | A machine that Caravel sets up |
| Manifest | A file ending in `.cvl` that describes a host |
| Resource | One thing to manage, such as a file, a package, a service or a user |
| Fact | Something Caravel knows about the host, such as its operating system |
| Handle | What a declaration gives back, so later lines can refer to it |
| Project | A directory of manifests, templates and data used together |

## Where Caravel is today

Caravel is in early development, and details may still change.

| Works | Not built yet |
|---|---|
| Files, packages, services, users, schedules and commands | Server and inventory |
| Reloading and restarting services on change | Modules in Rust |
| Single manifests and projects | Commands across many hosts |
| Modules in Luau: your own, or from git | |
| An agent that applies your code on a schedule | |
| Check mode, diffs, and run reports as JSON | |
| Built-in and custom facts | |
| Templates | |
| Encrypted values and files | |
| Editor support for Neovim | |

Caravel manages Linux hosts with systemd, and apt or dnf. Of the resources, only `File`,
`FileLine` and `Exec` also work on macOS, as do facts.

## How to read this book

New to Caravel? Read in order: [Installation](guide/installation.md),
[your first manifest](guide/first-manifest.md),
[the manifest language](guide/language.md), then the **Tutorials**. They assume you can open a
terminal and edit a text file, and explain the rest as it comes up. You do not need to know
Lua, or to have used a tool like this before.

Dip into the rest of the **Guide** when you need a subject in more depth.
[When something goes wrong](guide/troubleshooting.md) explains common errors. The
**Reference** lists every command, resource, fact and file format; it is generated from the
source code.
