# Working with AI assistants

Caravel carries a **skill**: instructions that teach an AI assistant how to write, check
and debug manifests. It is built into the binary, so it matches your version.

For Claude Code, run this in your project:

```sh
mkdir -p .claude/skills/caravel && caravel ai skill > .claude/skills/caravel/SKILL.md
```

Other assistants can be given the same text. Run the command again after upgrading.

The skill tells the assistant to preview with `--check` and to apply only when you ask.
Still read what it writes: a manifest run as root can do anything.
