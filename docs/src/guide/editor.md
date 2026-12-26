# Setting up your editor

Good editor support catches mistakes before you run anything: a misspelled property, a
wrong `ensure` value, a fact that does not exist. It also shows each resource's
documentation as you hover over it.

## Neovim

You need Neovim 0.11 or newer and
[luau-lsp](https://github.com/JohnnyMorganz/luau-lsp) (`brew install luau-lsp` on a Mac).
Install [caravel.nvim](https://github.com/caravel-io/caravel.nvim). With lazy.nvim:

```lua,ignore
{ "caravel-io/caravel.nvim", lazy = false }
```

If something does not work, `:checkhealth caravel` says what is missing.

Open a `.cvl` file and you get:

- highlighting (add the `luau` Tree-sitter parser for richer colours);
- completion, with a description of each field inside `File{ ... }`;
- documentation when you hover over a resource, a returned property or a fact;
- errors for wrong types, values and property names.

Files are checked in Luau's strict mode. Add `--!nonstrict` at the top of a file, or a
`.luaurc` file to the project, if that is too much. The editor does not yet follow
`require` into other files.

## Other editors

Treat `*.cvl` as Luau and give luau-lsp Caravel's definitions:

```sh
caravel editor types > caravel.d.luau
caravel editor types --docs > caravel.docs.json
```

Pass these as `--definitions=@caravel=caravel.d.luau` and `--docs=caravel.docs.json`.
VS Code and Zed extensions are planned.
