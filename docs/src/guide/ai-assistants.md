# Working with AI assistants

Caravel carries two **skills**: instructions that teach an AI assistant how to do something. They are built into the binary, so they
match your version.

| Skill | What it teaches | How to print it |
|---|---|---|
| `caravel` | To write, check and debug manifests | `caravel ai skill` |
| `caravel-module` | To write, test, document and release a [module](modules.md), in Luau or in Rust | `caravel ai skill module` |

For Claude Code, run this in your project:

```sh
mkdir -p .claude/skills/caravel .claude/skills/caravel-module
caravel ai skill > .claude/skills/caravel/SKILL.md
caravel ai skill module > .claude/skills/caravel-module/SKILL.md
```

Other assistants can be given the same text. Run the commands again after upgrading.

The first skill tells the assistant to preview with `--check` and to apply only when you ask.
Still read what it writes: a manifest run as root can do anything.

## Writing modules

With the second skill, you can ask for a resource that does not exist yet, such as:

> Write a Caravel module that manages the entries of our DNS server. Its API is described in `docs/dns.md`.

The skill has all steps, so you need not know them: how to choose between Luau and Rust, the commands, an example with every part explained, the
functions of the devkit, what a resource must do to be safe, and how to build, test, document and release it. It tells the assistant to try the
module only on a machine that can be thrown away, and to publish nothing unless you ask for it.

The assistant needs a machine with Caravel, and [Rust](modules.md#writing-a-module-in-rust) if the module is written in that. To judge the
result, look at these first:

- Does a second `caravel apply` say `0 changed`?
- Does `check` change nothing?
- What does it do with a value that it should refuse?
- Is anything secret in its output?

The tutorials [Your first module](tutorial-module.md) and [A module in Rust](tutorial-rust-module.md) explain how modules work.
