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
| `caravel init my-config --example` | The folders, with a small example that works: a role, two profiles, a file, a template and values. It only writes to `/tmp`, so you can apply it without root |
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
  secrets.lock        written by `caravel secrets`; commit it
```

```sh
caravel apply ./my-config --check
```

The folder with `Caravel.toml` is the project's **base**. Every path in the project starts there,
whichever file it is in. [`Caravel.toml`](../reference/caravel-toml.md) can also name another
manifest than `init.cvl`, and say which versions of Caravel can run the code.

### Other layouts

Caravel does not require these folders. A project can be completely flat, with every file beside `Caravel.toml`, or have folders of
your own choice: `require`, `source` and `template` take any path from the base. Only two things depend on where a file is:

- **Secrets.** A file with secrets for one host is recognized by its place, `data/<host>.cvl` or `data/<host>/`. Anywhere
  else, list it in [`[secrets.shared]`](secrets.md#who-can-read-what), with the hosts that may read it.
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
whatever that file returned. Paths are always from the base, not from the calling file. Leave
off the `.cvl`.

Return a function to let the caller decide the details:

```lua,ignore
-- lib/site.cvl
return function(port)
  caravel.core.Package{ name = "nginx" }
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
can also [use modules from git](modules.md#using-a-module-from-git).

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

## Validating

```sh
caravel validate
```

This checks the project you are in, without looking at or changing the system:

- that every `.cvl` file and `.tmpl` template parses;
- that each declaration's parameters make sense, by running every `.cvl` file without applying anything;
- that every `source` and `template` in the project is there;
- that no secret was left unencrypted, and `secrets.lock` and `Caravel.lock` are up to date;
- that the examples of your own [modules](modules.md) work, and their documentation is up to date.

A file that another one requires is run as a part of that one. All others are run by themselves, so a profile that no role uses yet
is checked too. Not run are the files in the folders of your own modules, as resources need parameters: their examples are run instead. A
folder with a `Caravel.toml` of its own is another project, so its files are not run either.

Some code is only for some hosts, such as a profile with `require("data/" .. facts.network.hostname)`. If the host that you check for has no
such file, the profile is only checked up to that line. That is no mistake, but a note says so:

```text
. is valid for desk (this machine)
not checked further, as this may be for another host: manifests/profile/app.cvl:2: require("data/desk"): no data/desk.cvl or data/desk/init.cvl in /home/anne/my-config
```

To check all of it, use the [facts of a host](#checking-for-another-host) that has the file. This is only so for a name that the code puts
together. If `require("data/web")` finds nothing, that is a mistake.

To check only one manifest, and what it requires, name it. You then say that it is for this host, so a missing file is always a
mistake:

```sh
caravel validate manifests/role/web.cvl
```

It needs no root and no keys. That has consequences for some code, which can fail here yet work under
`apply`:

- It follows only the branches this machine's facts lead to.
- Nothing looks at the system, so the properties of resources are not known. One that a resource always has reads as an empty
  list or table, the text `(unknown)`, the number 1 or `false`, depending on its type. If the declaration has a parameter
  of the same name, such as `path`, the property is what was given there. So code that goes through a list or puts text
  together needs no default for `validate`. A property that a resource may not have, such as `conf.owner`, is `nil`.
- A [secret](secrets.md) is not decrypted. It has the text `(secret)` instead, so code that reads
  something from it, such as `caravel.json.decode`, [fails](secrets.md#secrets-in-json-yaml-and-toml).

### Checking for another host

To follow the branches of a server from your own computer, save its facts once and validate
with them:

```sh
caravel facts --output json > web1.json          # on web1
caravel validate --facts facts/web1.json         # on your computer
caravel validate --facts facts                   # for every .json file in the folder facts
```

```text
. is valid for db1, web1
```

If you run a [server](../server/validate.md), it has the facts of all your hosts already, and
`caravel validate --server caravel.example.org` uses those.

Your code then sees the hostname, operating system and custom facts of each host. Keep one file for
each kind of server in the folder `facts` of your project, and CI uses them too. You can remove what you would rather not commit, such
as serial numbers. Code that uses a removed built-in fact then fails; a removed custom fact
reads as `nil`, as on any host without it.

The tutorials [Checking on your computer](tutorial-checking.md) and [Checking every change with GitHub Actions](tutorial-ci.md)
go through this, the checks below, and what each of them finds.

To run no code, and so have the same result on every machine, use `--no-run`.

### Checking every change

```sh
caravel init --ci github     # or gitlab
caravel init --hook
```

The first writes a workflow that runs `caravel validate` on every push. If the project has a folder
`facts`, it checks for [the hosts in it](#checking-for-another-host). Without one, it uses the facts of the
machine that it runs on, which is none of your hosts: code that needs `data/web1.cvl` then fails.
Commit the workflow, and change it as you like, such as to name your manifests. If a [module from git](modules.md#using-a-module-from-git)
is private, the workflow also needs a key that can read it.

The second has git run `caravel validate --no-run` before each commit on this computer. As that reads the
files on disk, it refuses a commit while there are Caravel files with changes that you did not `git add`. It also warns
about files that Caravel uses but that are not in git, as `git commit -a` leaves out new ones. Git does not
share hooks, so everyone does this once in their own clone. `git commit --no-verify` skips it.

`caravel init` never changes a file that exists. If there is one already, it shows what to add.
