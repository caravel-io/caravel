# Organising a project

One file is fine to begin with. As it grows, make a directory. This page is a summary:
[Tutorial 2](tutorial-project.md) builds a project step by step.

```sh
caravel project init my-config
```

That creates `Caravel.toml`, `init.cvl` and a small example in each of these:

- `files` is for files that are copied as they are, with `source`.
- `templates` is for files with gaps to fill in, with [`template`](templates.md). Keep them
  apart from `files`: copying a folder does not fill in the templates in it.
- `data` is for [values and secrets](secrets.md), including encrypted files.

It also makes a `.gitattributes`, so that GitHub highlights `.cvl` files.

Delete the examples when you no longer need them. A fuller project might look like this:

```text
my-config/
  Caravel.toml        optional if init.cvl exists
  init.cvl            what runs
  roles/web.cvl       require("roles/web")
  roles/db/init.cvl   require("roles/db")
  files/motd          source = "files/motd"
  templates/app.tmpl  template = "templates/app.tmpl"
  modules/apache/     your own resources, as caravel.apache.VirtualHost
  Caravel.lock        commits of the modules from git; commit it
  data/common.cvl     require("data/common")
  data/web1.cvl       values and secrets for the host web1
  data/web1/tls.key.age   an encrypted file for web1
  secrets.lock        written by `caravel secrets`; commit it
```

```sh
caravel apply ./my-config --check
```

The top directory is the project's **base**. [`Caravel.toml`](../reference/caravel-toml.md)
can name a different entrypoint and require a minimum Caravel version.

## Splitting code with `require`

`require("roles/web")` runs `roles/web.cvl`, or `roles/web/init.cvl`, once, and returns
whatever that file returned. Paths are always from the base, not from the calling file.

Return a function to let the caller decide the details:

```lua,ignore
-- roles/web.cvl
return function(port)
  caravel.core.Package{ name = "nginx" }
  caravel.core.File{
    path = "/etc/nginx/conf.d/site.conf",
    content = `server \{ listen {port}; }\n`,
  }
end
```

```lua,ignore
-- init.cvl
local web = require("roles/web")
web(8080)
```

Nothing outside the base can be required, and two files cannot require each other.

When a function like this grows many options, or several projects need it, turn it into a
[module](modules.md): a resource of your own, with its parameters checked and documented. You
can also [use modules from git](modules.md#using-a-module-from-git).

## Copying files

`source` names a file to copy, relative to the base:

```lua
caravel.core.File{
  path = "/etc/motd",
  source = "files/motd",
}
```

For a single manifest run on its own, the base is the folder it is in.

## Validating

```sh
caravel project validate ./my-config
```

This checks, without looking at or changing the system:

- that every `.cvl` file and `.tmpl` template parses;
- that each declaration's parameters make sense;
- that no secret was left unencrypted, and `secrets.lock` is up to date.

It needs no root and no keys, so it suits CI. It follows only the
branches this machine's facts lead to, and resource properties are `nil`, so code that
computes with them can fail here yet work under `apply`.

### Checking for another host

To follow the branches of a server from your own computer, save its facts once and validate
with them:

```sh
caravel facts --output json > web1.json          # on web1
caravel project validate . --facts web1.json     # on your computer
```

Your code then sees web1's hostname, operating system and custom facts. Keep one file for each
kind of server to check them all in CI. You can remove what you would rather not commit, such
as serial numbers. Code that uses a removed built-in fact then fails; a removed custom fact
reads as `nil`, as on any host without it.

To check only syntax and secrets, with the same result on every machine, use `--no-run`.
