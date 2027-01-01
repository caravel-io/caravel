# Linting and formatting

Two commands look at your code before it gets to a server. `caravel lint` finds mistakes, and `caravel fmt` writes all code in the same style. Both work on any computer, as they do not
look at the system, and neither needs root or a key for secrets.

## Find mistakes with `caravel lint`

In the folder of your project, run:

```sh
caravel lint
```

It checks all code of the project, and prints each mistake with its file and line:

```text
error: init.cvl:5: undefined variable 'onwer'
```

A manifest is only checked up to its first mistake, so run it again when you have corrected that. If there is nothing left, you see this:

```text
no mistakes found in .
```

These are the mistakes that it finds:

- a `.cvl` file or `.tmpl` template that does not parse;
- a parameter that does not exist, a value of the wrong type, or an undefined variable, by running every `.cvl` file without applying
  anything;
- a file that the code names and that is not in the project;
- a secret that was left unencrypted, a file with secrets that is encrypted for [other readers than those in `secrets.toml`](secrets.md#apply-changes-made-by-hand), and a `Caravel.lock` that is out of date;
- a mistake in the examples of your own [modules](modules.md), and documentation of theirs that is out of date.

### What depends on the host

`caravel lint` does not know your hosts, so it says nothing about these:

- A file whose name the code puts together, such as `require("data/" .. facts.network.hostname)`. If it is not there, the code gets a value
  that is not known, and goes on.
- `error` and `assert` in your code, such as `error("only for Red Hat")`.
- Code that is only for another system, such as after `if facts.os.family == "redhat" then`. It uses the facts of the computer that it runs on.

### Which files it runs

A file that another one requires is run as a part of that one. All others are run by themselves, so a profile that no role uses yet
is checked too. Not run are the files in the folders of your own modules, as resources need parameters: their examples are run instead. A
folder with a `Caravel.toml` of its own is another project, so its files are not run either.

To run only one manifest, and what it requires, name it:

```sh
caravel lint manifests/role/web.cvl
```

## Format code with `caravel fmt`

```sh
caravel fmt
```

This command writes every `.cvl` file of the project in one style, so that nobody has to think about it, and a diff only shows what somebody
changed. It never changes what the code does. This is what the style looks like, and there are no settings for it:

- Two spaces for each level, and lines of at most 120 characters.
- Each entry of a table is on a line of its own. Only a list of plain values, such as `{ "nginx", "curl" }`, can be on one line, if it fits and
  you wrote it that way.
- The `=` of the parameters of a resource are aligned.

So this code:

```text
caravel.core.File{ path = "/etc/motd",
  mode="0644", content='Ahoy\n' }
```

becomes this:

```lua,ignore
caravel.core.File{
  path    = "/etc/motd",
  mode    = "0644",
  content = "Ahoy\n",
}
```

`caravel fmt FILE` formats only that file, and `caravel fmt --check` writes nothing and fails if a file is not formatted, for CI. A file with a
mistake in it stays as it is. So does one with a comment in a place where it would get lost, such as between a name and its `=`, and the
message says which comment to move.

Most of the work is done by [StyLua](https://github.com/JohnnyMorganz/StyLua), which is part of Caravel, under the
[Mozilla Public License 2.0](https://www.mozilla.org/MPL/2.0/).

## Unknown values in `lint` and `validate`

Some values are not known without looking at the system. So that the code can run anyway, `caravel lint` and
`caravel validate` put something in their place:

- A property that a resource always has reads as an empty list or table, the text `(unknown)`, the number 1 or `false`, depending on its type. If the
  declaration has a parameter of the same name, such as `path`, the property is what was given there. So code that goes through a list or puts text
  together needs no default for these checks. A property that a resource may not have, such as `conf.owner`, is `nil`.
- A [secret](secrets.md) is not decrypted. It has the text `(secret)` instead, and so has [everything that is decoded from
  it](secrets.md#secrets-in-json-yaml-and-toml).

## In your editor and in git

[In Neovim](editor.md#neovim), both work while you write. For other editors, `caravel fmt -` reads the code from its input and prints it formatted.

Git can run `caravel lint` before each commit, and your CI can run both commands for every push. [Check code in git and CI](projects.md#check-code-in-git-and-ci) explains how
to set that up, and the tutorial [Checking on your computer](tutorial-checking.md) lets you try it.
