# Organizing a project

One file is fine to begin with. As it grows, make a directory. This page is a summary:
[Tutorial 2](tutorial-project.md) builds a project step by step.

```sh
caravel init my-config
```

On a terminal, it first asks whether you want a project or a [module](modules.md), and whether to
check your code on every push. For a project it creates `Caravel.toml` and these folders:

- `manifests/role` and `manifests/profile` are for your code: see [Roles and profiles](roles.md).
- `files` is for files that are copied as they are, with `source`.
- `templates` is for files with gaps to fill in, with [`template`](templates.md). Keep them
  apart from `files`: copying a folder does not fill in the templates in it.
- `data` is for [values and secrets](secrets.md), including encrypted files.

It also makes a `.gitattributes`, so that GitHub highlights `.cvl` files.

The folders are empty. Git does not keep empty folders, so each has a file `.gitkeep`, which you can delete once there is another file.

| Command | What is in the new project |
|---|---|
| `caravel init my-config` | The folders above |
| `caravel init my-config --example` | The folders, with a small example that works: a role, two profiles, a file, a template and values. It only writes to `/tmp`, so you can apply it without root: `caravel apply my-config/manifests/role/example.cvl` |
| `caravel init my-config --bare` | Only `Caravel.toml` and `.gitattributes`. It asks nothing |

A fuller project might look like this:

```text
my-config/
  Caravel.toml        marks the project; it may be empty
  init.cvl            what `caravel apply .` runs; optional
  hosts/db1.cvl       a manifest for one host; optional
  manifests/role/     what each kind of host gets: see Roles and profiles
  manifests/profile/  require("manifests/profile/web")
  files/motd          source = "files/motd"
  templates/app.tmpl  template = "templates/app.tmpl"
  modules/apache/     your own resources, as caravel.apache.VirtualHost
  Caravel.lock        commits of the modules from git; commit it
  data/common.cvl     require("data/common")
  data/web1.cvl       values and secrets for the host web1
  data/web1/tls.key.age   an encrypted file for web1
  secrets.toml        who can read the secrets; commit it
```

If a project has an `init.cvl`, you can apply it by the name of its folder:

```sh
caravel apply ./my-config --check
```

The folder with `Caravel.toml` is the project's **base**. Every path in the project starts there,
whichever file it is in. [`Caravel.toml`](../reference/caravel-toml.md) can also name another
manifest than `init.cvl`, and say which versions of Caravel can run the code.

### Other project layouts

Caravel does not require these folders. A project can be completely flat, with every file beside `Caravel.toml`, or have folders of
your own choice: `require`, `source` and `template` take any path from the base. Only two things depend on where a file is:

- **Secrets.** A file with secrets for one host is recognized by its place, `data/<host>.cvl` or `data/<host>/`. `data/common.cvl` is for
  all hosts. Share any other with [`caravel secrets share`](secrets.md#access-to-secrets).
- **Your own [modules](modules.md).** Each has a folder of its own. It can be anywhere, as `Caravel.toml` has its path.

We do recommend the layout above, for all but the smallest projects. Whoever knows one Caravel project then finds their way in the
next:

- organize manifests by [roles and profiles](roles.md), so that you can see what each host is for;
- keep values in `data`, apart from the code that uses them, so that you can change a value without
  touching code;
- keep files that are copied in `files`, and templates in `templates`.

## One manifest or several

With an `init.cvl`, every host runs the same command, and [facts](facts.md) decide what each one gets:

```sh
caravel apply .
```

You can also write a manifest for each host or kind of host, and name the one to apply:

```sh
caravel apply hosts/db1.cvl
```

Both ways can use the rest of the project. In `hosts/db1.cvl` too, `require("data/common")` finds
`data/common.cvl` at the base, and `source = "files/motd"` the file there.

For more than a few hosts, we suggest [roles and profiles](roles.md).

## Splitting code with `require`

`require("lib/site")` runs `lib/site.cvl`, or `lib/site/init.cvl`, once, and returns
whatever that file returned. If others require it too, they get the same value. Only files in `data/` are
[read anew each time](data.md). Paths are always from the base, not from the calling file, and have no `.cvl` at the end.

Return a function to let the caller decide the details:

```lua,ignore
-- lib/site.cvl
return function(port)
  caravel.core.Package{
    name = "nginx",
  }
  caravel.core.File{
    path    = "/etc/nginx/conf.d/site.conf",
    content = `server \{ listen {port}; }\n`,
  }
end
```

```lua,ignore
-- init.cvl
local site = require("lib/site")
site(8080)
```

Nothing outside the base can be required, and two files cannot require each other.

When a function like this grows many options, or several projects need it, turn it into a
[module](modules.md): a resource of your own, with its parameters checked and documented. You
can also [use modules from git](using-modules.md#add-a-module-from-git).

## Copying files

`source` names a file to copy, relative to the base:

```lua
caravel.core.File{
  path   = "/etc/motd",
  source = "files/motd",
}
```

A manifest that is not in a project, with no `Caravel.toml` in its folder or one above, uses the
folder it is in as its base.

## Checking the code

Two commands check a project. Neither looks at the system or changes it, and neither needs root or keys for secrets.

| Command | What it finds | What it needs |
|---|---|---|
| `caravel lint` | What is wrong on every host | Nothing. It works on any computer, also in CI |
| `caravel validate` | What does not work on your hosts | The facts of these hosts, from a [server](../server/validate.md) or from files |

[Linting and formatting](linting.md) has the details of `caravel lint`, and of `caravel fmt`, which writes all code in one style.

### Validate

```sh
caravel validate
```

This first does what `caravel lint` does. Then it runs the manifest of each host with the facts of that host, and everything has to work there: a
file such as `data/web3.cvl` has to be in the project, and an `error("...")` in the code is a mistake. The facts of a host name the manifest that its agent applies, so Caravel
checks that one.

| Where you run it | What it checks |
|---|---|
| On a host whose agent applies a manifest of this project | This host |
| Elsewhere, if `Caravel.toml` has a [`[server]`](../server/validate.md) | All hosts of the server |
| Elsewhere, without a server | This machine, with `init.cvl` |

```text
validating tortuga for 40 hosts of caravel.example.org:9140
error: web3: manifests/profile/app.cvl:2: require("data/web3"): no data/web3.cvl or data/web3/init.cvl in /home/blackbeard/tortuga
failed: 1 of 40 hosts, 1 error in 310 ms
```

You can name a manifest here too. Without a server, that is how you check a [role](roles.md) for the machine that you are on:

```sh
caravel validate manifests/role/web.cvl
```

Without a server, you can also save the facts of a host in a file:

```sh
caravel facts --output json > web1.json
```

Copy that file to a folder `facts` in the project on your computer. There, you can check the code for this host, or for all hosts that have a file in the folder:

```sh
caravel validate --facts facts/web1.json
caravel validate --facts facts
```

```text
validating tortuga for 2 hosts
2 hosts are valid in 12 ms
```

If the facts name no manifest, or one that is not from a repository, Caravel checks `init.cvl` for the host. If the project has none either, it says that there is nothing to check. You can also name the manifest for these hosts:
`caravel validate manifests/role/web.cvl --facts facts/web1.json`.

You can remove what you would rather not commit, such as serial numbers. Code that uses a removed built-in fact then fails; a removed custom fact
reads as `nil`, as on any host without it.

The tutorials [Checking on your computer](tutorial-checking.md) and [Checking every change with GitHub Actions](tutorial-ci.md)
let you try these checks, and show what each of them finds.

### Check code in git and CI

```sh
caravel init --ci github     # or gitlab
caravel init --hook
```

The first writes a workflow that runs `caravel lint` and `caravel fmt --check` on every push. If the project has a folder
`facts`, it runs `caravel validate` for [the hosts in it](#validate) in place of `lint`.
Commit the workflow, and change it as you like, such as to name your manifests. If a [module from git](using-modules.md#add-a-module-from-git)
is private, the workflow also needs a key that can read it.

The second has git run `caravel lint` before each commit on this computer. As that reads the
files on disk, it refuses a commit while there are Caravel files with changes that you did not `git add`. It also warns
about files that Caravel uses but that are not in git, as `git commit -a` leaves out new ones. Git does not
share hooks, so everyone does this once in their own clone. `git commit --no-verify` skips it.

`caravel init` never changes a file that exists. If there is one already, it shows what to add.
