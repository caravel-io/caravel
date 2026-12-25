# Caravel for Neovim

Filetype and highlighting for `*.cvl`, plus completion and type checking through
[`luau-lsp`](https://github.com/JohnnyMorganz/luau-lsp). Needs Neovim 0.11+, and
`caravel` and `luau-lsp` on your `PATH`.

From a local checkout, with lazy.nvim:

```lua
{ dir = "~/path/to/caravel/editors/neovim", lazy = false }
```

Without a plugin manager:

```lua
vim.opt.runtimepath:prepend(vim.fn.expand("~/path/to/caravel/editors/neovim"))
```

- Types and descriptions come from `caravel editor types`, so they match the version you have
  installed. Hover a resource or a returned property for its docs; completion inside
  `File{ ... }` describes each field. Hovering a field name there shows only its type.
- Files are checked in Luau's strict mode. Add `--!nonstrict` to a file, or a `.luaurc`
  to the project, to relax it.
- The project root is the nearest `Caravel.toml`, else the highest `init.cvl`.
- `require` is not followed: no completion for what another file returns.
