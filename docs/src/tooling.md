# Editors and AI assistants

## Editors

Tell your editor to treat `*.cvl` files as Luau. For completion and type checking with
[luau-lsp](https://github.com/JohnnyMorganz/luau-lsp), add the definitions file
[`types/caravel.d.luau`](https://github.com/caravel-io/caravel/blob/main/types/caravel.d.luau).
In strict mode (`--!strict`) it catches wrong types, wrong `ensure` values and
misspelled properties. Unknown parameters are only caught by `caravel` itself.

## AI assistants

A skill describing how to write and check manifests is built into the binary. For
Claude Code:

```sh
mkdir -p .claude/skills/caravel && caravel ai skill > .claude/skills/caravel/SKILL.md
```
