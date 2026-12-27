# Modules

A module adds resources, such as `caravel.apache.VirtualHost`. They work like the built-in ones:
wrong parameters are errors, `--check` and `on_change` work, and your editor completes and
documents them. You can use a module from a git repository, or write your own.

## Using a module from git

In a project, give the address of the module's repository and the version you want:

```sh
caravel module add https://github.com/example/caravel-motd --tag v1.0.0
```

```text
added motd v1.0.0 (3f1c2ab) to Caravel.toml and Caravel.lock
use it as caravel.motd.Banner
```

There is no `require`: every module in `Caravel.toml` is there in your manifests. To read about
its resources, run `caravel module docs motd`, or hover over one in your [editor](editor.md).

**A module can do anything on your hosts, as root.** Read its code before you use it, and again
before you update it.

### Versions

The command wrote this to `Caravel.toml`:

```toml
[dependencies]
motd = { git = "https://github.com/example/caravel-motd", tag = "v1.0.0" }
```

It also wrote the exact commit to `Caravel.lock`. Commit both files. Every host then runs the same
code, even if someone moves the tag, and `caravel apply` never changes the commit.

To move to another version, change the tag and run `caravel module update motd`. Without a name, it
updates every module from git.

Instead of `tag`, you can use `rev` with a full commit, or `branch`. With a branch,
`caravel module update` moves to its latest commit.

If a repository holds several modules, `--dir modules/motd` says which folder to use. `--name`
gives a module another name in your project.

### What hosts need

Each host downloads a module once, the first time it needs that commit. So it needs `git`, and must
be able to reach the repository. For a private one, use an address such as
`git@github.com:example/caravel-motd.git`, and give the user who runs Caravel, often root, an SSH key
that can read it. Put the server in that user's `known_hosts` too, as Caravel cannot ask.

Downloads are kept in `/var/cache/caravel` for root, and in `~/.cache/caravel` for others. To keep
them elsewhere, set `cache_dir` in the [settings](../reference/config-toml.md) of the machine. You
can delete this folder at any time.

If a module uses other modules, add those to your project as well.

## Writing a module

You write a module in Luau, by combining other resources. Modules in Rust, for what the
[built-in resources](resources.md) cannot do, are not built yet.

If you only need something in one place, a [function](language.md#functions) is simpler. Write a
module when you want its parameters checked and documented, or want to use it in several projects.

### Your first module

In a project, run:

```sh
caravel module new-resource apache.VirtualHost
```

This creates `modules/apache/VirtualHost.cvl` with a small example that already works, and adds
the module to `Caravel.toml`:

```toml
[dependencies]
apache = { path = "modules/apache" }
```

The name on the left is the one you use in manifests. A relative `path` starts at the project's
base, and may lead outside it, as in `../caravel-apache`.

Replace the example with a website served by Apache on Debian or Ubuntu:

**`modules/apache/VirtualHost.cvl`**

```lua,ignore
--- A website served by Apache.
---
--- ```lua
--- caravel.apache.VirtualHost{
---   name = "example.com",
---   root = "/srv/example",
--- }
--- ```
export type Params = {
  --- Domain name of the site.
  name: string,
  --- Folder with the site's files.
  root: string,
  --- Port to listen on. Defaults to `80`.
  port: number?,
  --- Other names for the site.
  aliases: { string }?,
}

export type Returns = {
  --- Path of its configuration file.
  path: string,
}

return function(p: Params): Returns
  local conf = caravel.core.File{
    path = "/etc/apache2/sites-enabled/" .. p.name .. ".conf",
    template = "templates/vhost.conf.tmpl",
    vars = {
      name = p.name,
      root = p.root,
      port = p.port or 80,
      aliases = p.aliases or {},
    },
  }

  return { path = conf.path }
end
```

**`modules/apache/templates/vhost.conf.tmpl`**

```text
<VirtualHost *:<%= port %>>
  ServerName <%= name %>
<% for _, alias in aliases do %>
  ServerAlias <%= alias %>
<% end %>
  DocumentRoot <%= root %>
  <Directory <%= root %>>
    Require all granted
  </Directory>
</VirtualHost>
```

Now use it:

**`init.cvl`**

```lua,ignore
caravel.core.Package{
  name = "apache2",
  refresh = true,
}
local apache = caravel.core.Service{
  name = "apache2",
  ensure = "running",
}

caravel.apache.VirtualHost{
  name = "example.com",
  root = "/srv/example",
  aliases = { "www.example.com" },
  on_change = apache.reload,
}
```

In the output, you see what the module declared:

```text
changed: File /etc/apache2/sites-enabled/example.com.conf (created) in apache.VirtualHost example.com
```

## The parts of a resource

A file whose name starts with a capital letter is a resource, named after the file. It has:

- **`Params`**, a type with the parameters. The `---` comment above it describes the resource, and
  one above each parameter describes that.
- **`Returns`**, a type with what a declaration returns. Leave it out if there is nothing.
- **The function** at the end, which gets the parameters as `p` and declares other resources.

Every resource also accepts `on_change` and returns `changed`, without you writing anything. It has
changed if anything it declared has.

`p.port or 80` gives a parameter its default. Say so in its comment, as readers cannot see the code.

### Writing its documentation

Every resource looks the same when you hover over its name. Caravel puts that together, so you only
write the descriptions:

1. a link to its page, once that is [online](#sharing-a-module);
2. a short description: the first paragraph above `Params`;
3. **Parameters**: every parameter with its type, from `Params`;
4. **Examples**: the code that the comment above `Params` ends with, in a block that starts with
   three backticks and `lua`. `caravel validate` runs it, so it must work by itself;
5. **Details**: anything else you wrote above `Params`.

So keep the first paragraph to a sentence that says what the resource is, and do not list the
parameters yourself. Above each parameter, say what it does and what it defaults to.

### Types

| Type | Accepts |
|---|---|
| `string`, `number`, `boolean` | Such a value |
| `"http" \| "https"` | One of these strings |
| `{ string }` | A list of strings |
| `{ [string]: number }` | A table with any names, here with numbers |
| `{ path: string, deny: boolean? }` | A table with these names |
| `Path` | A file in the project that uses the module; see below |
| `ServiceHandle` | What a `Service` returned; the same goes for the other resources |
| `() -> ()` | A function |
| `any` | Anything |

A `?` after a type makes it optional. `string | number` accepts either. You can give a type a name of
its own in the same file, as in `type Location = { path: string }`, and use it in `Params`.

### Files

In a module, `source`, `template` and `require` start at the module's own folder, so it can bring its
own templates.

A file that the user of your module chooses should start at *their* project instead. Give that
parameter the type `Path`:

```lua,ignore
export type Params = {
  --- A page to show when something is not found.
  error_page: Path?,
}
```

You can pass `p.error_page` to `source` as it is.

### Defaults

If a default is the same everywhere, give it where you use the parameter, as in `p.port or 80`. If it
depends on the system, put it in a file of its own, so that readers can find it:

```lua,ignore
-- data/defaults.cvl
local by_family = {
  debian = { package = "apache2", sites = "/etc/apache2/sites-enabled" },
  redhat = { package = "httpd", sites = "/etc/httpd/conf.d" },
}
return by_family[facts.os.family] or error("apache does not support " .. facts.os.family)
```

```lua,ignore
-- VirtualHost.cvl
local defaults = require("data/defaults")
```

`defaults.sites` is then the right folder for the host. Nobody can change these values from outside
the module: whoever uses it passes a parameter instead.

### Methods

A module can return methods too, so that its users need not know about the service behind it:

```lua,ignore
export type Returns = {
  --- Load the configuration again.
  reload: () -> (),
}

return function(p: Params): Returns
  local service = caravel.core.Service{ name = "apache2", ensure = "running" }
  return { reload = service.reload }
end
```

Others can then write `on_change = server.reload`.

## Things to know

- **Share what several resources need.** Declaring something twice is an error in modules too. If
  each virtual host declared the `apache2` package, a second one would fail. Put the package and
  service in a resource of their own, such as `caravel.apache.Server`, which people declare once.
- **More resources** go in the same folder: `caravel module new-resource apache.Server`.
- **Files starting with a small letter** are not resources. Use them for code to `require`.
- **Declare things only in the function.** Outside it, that is an error.
- **To refuse a value**, call `error("port 22 is for SSH")`. The message says which declaration it was.
- **When something it declares fails**, the message ends with the declaration that led there:

  ```text
  failed: File /etc/apache2/sites-enabled/example.com.conf at modules/apache/VirtualHost.cvl:25: parent directory /etc/apache2/sites-enabled does not exist
    in apache.VirtualHost example.com at init.cvl:10
  ```

## Checking and documenting it

| To | Run |
|---|---|
| Check the project, its modules and their examples | `caravel validate` |
| See what would change | `sudo caravel apply . --check --diff` |
| Write the module's documentation | `caravel module build apache` |
| Read it in the terminal | `caravel module docs apache` |

In [Neovim](editor.md), your module is completed and documented as soon as you save it, and mistakes in
its own code are marked, such as `p.prot`.

## Sharing a module

To use a module in several projects, give it a git repository of its own, with its files at the top:

```text
caravel-apache/
  Caravel.toml             says that this is a module
  VirtualHost.cvl          caravel.apache.VirtualHost
  templates/vhost.conf.tmpl
  docs/VirtualHost.md      written by `caravel module build`
```

To start one, run `caravel init --module apache` in a new folder, then
`caravel module new-resource VirtualHost`. If the module is in a project now, copy its files there
instead of the second step.

**`Caravel.toml`**

```toml
caravel = ">=0.2"

[module]
name = "apache"
```

`caravel` is optional, and says which versions of Caravel the module works with.

Manifests in this folder can use the module without listing it. To try your changes, write one, such
as `examples/site.cvl`, and run `caravel apply examples/site.cvl --check`.

Before you push a change, run:

```sh
caravel module build
caravel validate
```

The first writes a page for each resource to the `docs` folder, as in `docs/VirtualHost.md`.
Commit these with your code. The second also runs the examples in your comments, so each must
work by itself. `caravel init --ci github` has GitHub [do
that](projects.md#checking-every-change) on every push.  GitHub, GitLab and others show them as
they are, so there is no website to set up. Once a page is pushed, editors link to it at the top
of the resource's documentation.

Then tag the version, for others to use:

```sh
git tag v1.0.0
git push origin v1.0.0
```

To try a change in a project before you push it, point the project to your copy for a while:

```toml
[dependencies]
apache = { path = "../caravel-apache" }
```
