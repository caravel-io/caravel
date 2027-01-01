# Working with AI assistants

Caravel carries four **skills**: instructions that teach an AI assistant how to do something. They are built into the program, so they
match your version. First [install Caravel](installation.md) where your assistant works, which is mostly your own computer. There, it can write and check code without changing anything on your servers.

| Skill | What it teaches | How to print it |
|---|---|---|
| `caravel` | To write, check and debug manifests | `caravel ai skill manifest` |
| `caravel-agent` | To install Caravel on a host and run its [agent](agent.md), for people who look after hosts and need not write code | `caravel ai skill agent` |
| `caravel-module` | To write, test, document and release a [module](modules.md), in Luau or in Rust | `caravel ai skill module` |
| `caravel-server` | To set up and run a [Caravel server](../server/introduction.md) | `caravel ai skill server` |

`caravel ai skill` alone prints this list, and how to save a skill.

Save them where your assistant looks for skills. For Claude Code, this makes them known in all your projects:

```sh
mkdir -p ~/.claude/skills/caravel ~/.claude/skills/caravel-agent \
  ~/.claude/skills/caravel-module ~/.claude/skills/caravel-server
caravel ai skill manifest > ~/.claude/skills/caravel/SKILL.md
caravel ai skill agent > ~/.claude/skills/caravel-agent/SKILL.md
caravel ai skill module > ~/.claude/skills/caravel-module/SKILL.md
caravel ai skill server > ~/.claude/skills/caravel-server/SKILL.md
```

To share them with everyone who works on a project, use `.claude/skills` in the project instead, and commit it.

For any other assistant, save the text as a file and tell the assistant to read it. If it can run commands, this is enough:

> Caravel is installed here. Run `caravel ai skill manifest` and read all of it before you write code for Caravel.

Then you can ask for what you want, such as:

> Write a manifest that installs nginx, with the page in `files/index.html`, and make nginx reload when its settings change. Check it with `caravel lint`. Do not apply it.

On the server, `sudo caravel apply <manifest> --check --diff` shows what it would change, before you apply it.

Run the commands again after upgrading.

The first skill tells the assistant to preview with `--check` and to apply only when you ask.
Still read what it writes: a manifest run as root can do anything.

## Writing modules

With the skill for modules, you can ask for a resource that does not exist yet, such as:

> Write a Caravel module that manages the entries of our DNS server. Its API is described in `docs/dns.md`.

The skill takes the assistant from the choice between Luau and Rust to a release. It tells the assistant to try the
module only on a machine that can be thrown away, and to publish nothing unless you ask for it.

The assistant needs a machine with Caravel, and [Rust](modules.md#writing-a-module-in-rust) if the module is written in that. To judge the
result, look at these first:

- Does a second `caravel apply` say `0 changed`?
- Does `check` change nothing?
- What does it do with a value that it should refuse?
- Is anything secret in its output?

The tutorials [Your first module](tutorial-module.md) and [A module in Rust](tutorial-rust-module.md) explain how modules work.

## Running a host

The skill for the agent covers installing Caravel, the settings, code from git, trying a branch on one host, pausing, reports, restoring a file, and what the
messages mean. It tells the assistant to look with `--check` first, and to ask you before a real run, before it resumes a paused agent, restores a file, or changes where the code
comes from or which version of Caravel the host has.

## Running the server

The skill for the server covers setting it up, letting hosts join, accounts and tokens, signing in with a provider, commands on hosts, modules, versions of Caravel, backups, and finding out why a host does
not connect. It tells the assistant to ask before it removes anything or runs a command on hosts, to compare fingerprints, and to leave commands that print a secret to you. What
an assistant reads becomes part of the conversation, so do not paste the pre-shared key or an access token there.
