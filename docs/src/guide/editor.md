# Setting up your editor

Your editor can show mistakes before you run anything: a misspelled property, a
wrong `ensure` value, a fact that does not exist. It also shows each resource's
documentation as you hover over it.

## Neovim

You need Neovim 0.11 or newer and
[luau-lsp](https://github.com/JohnnyMorganz/luau-lsp). Install luau-lsp from Neovim with
[Mason](https://github.com/mason-org/mason.nvim) (`:MasonInstall luau-lsp`), or on a Mac with
`brew install luau-lsp`.

Then install [caravel.nvim](https://github.com/caravel-io/caravel.nvim). With Neovim's own
plugin manager (0.12 or newer):

```lua,ignore
vim.pack.add({ "https://github.com/caravel-io/caravel.nvim" })
```

With lazy.nvim:

```lua,ignore
{ "caravel-io/caravel.nvim", lazy = false }
```

If something does not work, `:checkhealth caravel` says what is missing.

Open a `.cvl` file and you get:

- highlighting (add the `luau` Tree-sitter parser for richer colors);
- completion, with a description of each field inside `File{ ... }`;
- documentation when you hover over a resource, a parameter, a returned property or a fact;
- errors for wrong types, values and property names;
- the errors of [`caravel lint`](projects.md#check-code-in-git-and-ci) for the whole project, each time you save a file. They appear at their lines;
- formatting, with [`caravel fmt`](linting.md#format-code-with-caravel-fmt): `:lua vim.lsp.buf.format()`, or the key that you use for it;
- all of that for the [modules](using-modules.md) in your project's `Caravel.toml` too, and for resources [with defaults](resources.md#defaults). Modules from git
  are downloaded the first time.

Files are checked in Luau's strict mode. Add `--!nonstrict` at the top of a file, or a
`.luaurc` file to the project, if that is too much. The editor does not yet follow
`require` into other files.

## Vim

The [packages](installation.md#with-a-package) for Debian and Red Hat systems bring highlighting and indenting for Vim 8.0 or newer. There is nothing to
set up. If you installed Caravel in another way, copy the files from the folder `share` of the
[release](installation.md#from-a-release):

```sh
mkdir -p ~/.vim
cp -R share/vim/vimfiles/. ~/.vim/
```

Vim only highlights if its settings, in `~/.vimrc`, have these two lines:

```vim
syntax on
filetype plugin indent on
```

Vim completes and checks nothing. `caravel lint` finds the mistakes that another editor shows while you type.

## Other editors

Treat `*.cvl` as Luau and give luau-lsp Caravel's definitions:

```sh
caravel editor types > caravel.d.luau
caravel editor types --docs > caravel.docs.json
```

Run them in your project, so that they include its [modules](using-modules.md), and again when a module
changes. Then have your editor pass them to `luau-lsp`, as `--definitions=@caravel=caravel.d.luau` and `--docs=caravel.docs.json`.

To format a file, have your editor run `caravel fmt -`. It reads the code from its input, and prints it [formatted](linting.md#format-code-with-caravel-fmt).

An [extension for Zed](https://github.com/caravel-io/caravel.zed) is experimental, and one for VS Code is planned.
