# Using and writing modules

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

It also wrote the exact commit to `Caravel.lock`. Both of these files belong in git. Every host then runs the same
code, even if someone moves the tag, and `caravel apply` never changes the commit.

`caravel module outdated` asks the repositories which modules have a newer version, and changes nothing:

```text
motd: v1.0.0 -> v1.1.0, see https://github.com/example/caravel-motd/releases/tag/v1.1.0
```

To move to another version, change the tag and run `caravel module update motd`. Without a name, it
updates every module from git or a server. It shows what is different for the code that uses the module:

```text
updated: motd v1.0.0 (cb0dfca) -> v1.1.0 (9eae63b)
  motd.Banner: the parameter color is new (string), and required
  motd.Site is new
```

This compares the resources, their parameters, properties and methods. It does not show changes in what a resource does, so
read the notes of the release too, and run `caravel lint` and `caravel apply --check`.

Instead of `tag`, you can use `rev` with a full commit, or `branch`. With a branch,
`caravel module update` moves to its latest commit.

If a repository holds several modules, `--dir modules/motd` says which folder to use. `--name`
gives a module another name in your project.

### Access of hosts to modules

Each host downloads a module once, the first time it needs that commit. So it needs `git`, and must
be able to reach the repository. For a private one, use an address such as
`git@github.com:example/caravel-motd.git`, and give the user who runs Caravel, often root, an SSH key
that can read it. Put the server in that user's `known_hosts` too, as Caravel cannot ask.

That is enough for a module in Luau. The binaries of a module in Rust come from a release, which has to be public. If its repository is private, publish the
module on [a Caravel server](deploying-modules.md#publish-to-a-caravel-server): hosts that have joined get all of it from there, and need no key.

Downloads are kept in `/var/cache/caravel` for root, and in `~/.cache/caravel` for others. To keep
them elsewhere, set `cache_dir` in the [settings](../reference/config-toml.md) of the machine. What no
run has used for 90 days is deleted when a module is downloaded, and you can delete the whole folder at any time.

If a module uses other modules, your project has to list those as well. `caravel module add` looks at the `[dependencies]` of the module, and offers
to add the ones that you do not have:

```text
added apache v1.0.0 (3f1c2ab) to Caravel.toml and Caravel.lock
use it as caravel.apache.VirtualHost
apache uses the module php, which is not in Caravel.toml:
  php = { git = "https://github.com/example/caravel-php", tag = "v2.1.0" }
Add it too? [Y/n]
```

`--yes` adds them without a question. If your project has another version of `php`, it says so and changes nothing. There is one version of each
module in a project, and you choose it.

## Writing a module

You write a module in Luau, by combining other resources. What the [built-in
resources](resources.md) cannot do, you write [in Rust](#writing-a-module-in-rust). Both can be in one
module, and whoever uses it sees no difference. Start with Luau if you can: it is shorter, and there is
nothing to compile.

To learn it by doing, follow the tutorial [Your first module](tutorial-module.md), which takes about
30 minutes. This page explains the parts. An AI assistant can write one too, with [the skill for
that](ai-assistants.md#writing-modules).

Write one for software with settings that somebody should be able to change, also if you only use it in one place, and for what several profiles or
projects need. The [Roles and profiles](roles.md) guide says more, under [Profiles and modules compared](roles.md#profiles-and-modules-compared). To repeat a few lines in one file, a [function](language.md#functions) is simpler.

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

The comments with three dashes (`---`) in that file are the documentation of the resource. Your editor
shows them as hints when someone hovers over the resource or a parameter, or completes one, and `caravel module docs`
and the module's pages are made from them too. Nobody sees more than what you write there, so write useful ones, as in
the example below: what the resource does, how to use it, what each parameter is for, and what it defaults to.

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
    path     = "/etc/apache2/sites-enabled/" .. p.name .. ".conf",
    template = "templates/vhost.conf.tmpl",
    vars     = {
      name = p.name,
      root = p.root,
      port = p.port or 80,
      aliases = p.aliases or {},
    },
  }

  return {
    path = conf.path,
  }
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
}

local site = caravel.apache.VirtualHost{
  name    = "example.com",
  root    = "/srv/example",
  aliases = { "www.example.com" },
}

caravel.core.Service{
  name      = "apache2",
  ensure    = "running",
  reload_if = { site.changed },
}
```

In the output, you see what the module declared:

```text
changed: File /etc/apache2/sites-enabled/example.com.conf (created) in apache.VirtualHost example.com
```

## Parts of a resource in Luau

A file whose name starts with a capital letter is a resource, named after the file. It has:

- **`Params`**, a type with the parameters. The `---` comment above it describes the resource, and
  one above each parameter describes that.
- **`Returns`**, a type with what a declaration returns. Leave it out if there is nothing. What has no `?` must
  always be there, and a run fails if it is not. So whoever uses your resource can go through a list in it without
  writing `or {}`. In `caravel lint`, which has no real values, such a property is [empty or
  `(unknown)`](projects.md#unknown-values-in-lint-and-validate).
- **The function** at the end, which gets the parameters as `p` and declares other resources.

Every resource also accepts [`on_change`](reacting.md) and returns `changed`, without you writing anything. It
has changed if anything it declared has. It has [`with`](resources.md#defaults) too, for those who want to
declare it many times with the same parameters.

`p.port or 80` gives a parameter its default. Say so in its comment, as readers cannot see the code.

### Documentation of a module

Every resource looks the same when you hover over its name. Caravel puts that together, so you only
write the descriptions:

1. a link to its page, once that is [online](#sharing-a-module);
2. a short description: the first paragraph above `Params`;
3. **Parameters**: every parameter with its type, from `Params`;
4. **Examples**: the code that the comment above `Params` ends with, in a block that starts with
   three backticks and `lua`. `caravel lint` runs it, so it must work by itself;
5. **Details**: anything else you wrote above `Params`.

So keep the first paragraph to a sentence that says what the resource is, and do not list the
parameters yourself. Above each parameter, say what it does and what it defaults to.

### Types of parameters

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

### Files in a module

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

You can pass `p.error_page` to `source` as it is. An address such as `https://...` is left alone. A
relative path that is not in the project is an error, which `caravel lint` finds too.

### Names of modules and resources

In the output of a run, a resource is called after its parameter `name`, or `path` if it has no `name`. So
give yours a `name` if people declare it more than once:

```text
changed: File /etc/apache2/sites-enabled/example.com.conf (created) in apache.VirtualHost example.com
```

### Defaults in a module

If a default is the same everywhere, give it where you use the parameter, as in `p.port or 80`. If it
depends on the system, put it in a file of its own, so that readers can find it:

```lua,ignore
-- data/defaults.cvl
local by_family = {
  debian = {
    package = "apache2",
    sites = "/etc/apache2/sites-enabled",
  },
  redhat = {
    package = "httpd",
    sites = "/etc/httpd/conf.d",
  },
}
return by_family[facts.os.family] or error("apache does not support " .. facts.os.family)
```

```lua,ignore
-- VirtualHost.cvl
local defaults = require("data/defaults")
```

`defaults.sites` is then the right folder for the host. Nobody can change these values from outside
the module: whoever uses it passes a parameter instead.

### Methods of a resource

A module can return methods too, so that its users need not know about the service behind it:

```lua,ignore
export type Returns = {
  --- Load the configuration again.
  reload: () -> (),
}

return function(p: Params): Returns
  local service = caravel.core.Service{
    name   = "apache2",
    ensure = "running",
  }
  return {
    reload = service.reload,
  }
end
```

Others can then write `on_change = server.reload`.

## Limits of modules in Luau

- **Declare what your resource needs**, also if others declare it too. Each virtual host can declare the `apache2`
  package: the first one installs it, and for the rest there is nothing to do. Something with settings that people choose,
  such as the port of the server, is better in a resource of its own, such as `caravel.apache.Server`: if two
  virtual hosts set different ports, the last one would win.
- **More resources** go in the same folder: `caravel module new-resource apache.Server`.
- **Files starting with a small letter** are not resources. Use them for code to `require`.
- **Names.** A module's name has small letters, digits and `_`. It cannot be `core`, `secret`, `encrypt`,
  `try`, `failure` or `extras`, or that of a [function in `caravel`](data.md#json-yaml-and-toml), such as `json` or `merge`.
- **Declare things only in the function.** Outside it, that is an error.
- **To refuse a value**, call `error("port 22 is for SSH")`. The message says which declaration it was.
- **When something it declares fails**, the message ends with the declaration that led there:

  ```text
  failed: File /etc/apache2/sites-enabled/example.com.conf at modules/apache/VirtualHost.cvl:25: parent directory /etc/apache2/sites-enabled does not exist
    in apache.VirtualHost example.com at init.cvl:10
  ```

## Check and document a module

| To | Run |
|---|---|
| Check the project, its modules and their examples | `caravel lint` |
| See what would change | `sudo caravel apply . --check --diff` |
| Run the tests in Rust, and apply the examples, twice, in a container | `caravel module test apache` |
| Write the module's documentation | `caravel module build apache` |
| Read it in the terminal | `caravel module docs apache` |

In [Neovim](editor.md), your module is completed and documented as soon as you save it, and mistakes in
its own code are marked, such as `p.prot`.

### Test a module in a container

`caravel lint` runs the examples without changing anything, so it cannot tell whether they work. `caravel module test` applies them:

```sh
caravel module test apache
```

```text
preparing debian:13
passed: apache.VirtualHost on debian:13
1 of 1 examples passed
```

- Each example is applied in a new container, as root and with systemd running. The container is deleted afterward.
- It is then applied again. If the second run changes anything, the resource is not idempotent, and the test fails and says what changed. So does an `Exec`
  without `creates`, `unless` or `onlyif`, as it runs every time.
- If the module has code in [Rust](#writing-a-module-in-rust), its own tests come first: see [below](#tests-of-a-module-in-rust).
- It needs [Docker](https://docs.docker.com/get-started/get-docker/) or Podman. The first run prepares an image with systemd, which takes a minute.
- `--image rockylinux:9` tests on another system instead of Debian 13. Repeat it to test on several.
- `--binary FILE` tests with another program of Caravel for Linux, such as one that you built yourself, in place of the one that runs the command.
- A resource in Rust is compiled first, if its code has changed.
- With Docker, the containers are privileged, as systemd needs that. A program in one could take over your computer, so only test modules that you trust.

What the examples need first goes in `tests/setup.cvl`, in the folder of the module. The example of `VirtualHost` above needs Apache, which another part of
the manifest installs:

**`modules/apache/tests/setup.cvl`**

```lua,ignore
caravel.core.Package{
  name = "apache2",
}

caravel.core.File{
  path   = "/srv/example",
  ensure = "directory",
}
```

It is a manifest, and is applied in each container before the example. It may change something each time.

An example that cannot work in a container, such as one that loads a kernel module, can begin with `lua,ignore` in place of `lua`. `caravel lint` and
`caravel module test` then leave it out.

### Tests of a module in Rust

In a module with code in Rust, `caravel module test` begins with the tests that you wrote in Rust. It runs `cargo test` for this, on your computer and
as you, not in a container:

```sh
caravel module test web
```

```text
    Finished `test` profile [unoptimized + debuginfo] target(s) in 4.02s
     Running unittests src/main.rs (modules/web/target/debug/deps/web-a32f2f1e7607c7a9)
passed: 2 tests in Rust
    Finished `release` profile [optimized] target(s) in 12.30s
built modules/web/artifacts/linux-x86_64 (2.1 MB)
preparing debian:13
passed: web.Login on debian:13
1 of 1 examples passed
```

- If one fails, or they do not compile, the output of `cargo test` is shown, and the examples are not applied.
- `cargo test` needs a C compiler to link, such as the package `gcc` on Linux.
- A test must not change your computer, as it runs with your rights. What a resource changes is tested by its examples, in the container.
- A module without tests in Rust is no failure. `caravel module test` then says `web has no tests in Rust`, and goes on.

## Writing a module in Rust

A resource in Rust is part of a small program that comes with the module. Caravel starts it to look at
the system and to change it. To learn it by doing, follow the tutorial [A module in
Rust](tutorial-rust-module.md), which takes about an hour.

You need [Rust](https://rustup.rs) with the target `x86_64-unknown-linux-musl` or
`aarch64-unknown-linux-musl`, and a linker such as the one in the package `gcc`. Then run, in a project:

```sh
caravel module new-resource web.Login --rust
caravel module build web
```

The first writes an example that works, and the second compiles it. A second resource in the same module
gets a file of its own, and `new-resource` says which lines to add to `src/main.rs`.

In Rust, the comments that editors and the documentation show are those with three slashes (`///`), above the struct
and above each of its fields.

### The files

```text
modules/web/
  Cargo.toml                 the libraries it needs
  Cargo.lock                 their exact versions
  src/main.rs                lists the resources
  src/login.rs               caravel.web.Login
  .gitignore                 leaves out what is compiled
  artifacts/linux-aarch64    the program, compiled: a binary
  artifacts/description.json what its resources are, for documentation and editors
  docs/Login.md
```

`caravel module build` writes `artifacts` and `docs`. **Commit `docs` and `artifacts/description.json`**, and none of the
binaries: `.gitignore` leaves them out, and also `target`, where Rust keeps its own files. Hosts have no Rust, and
get the binary from a release of the module: see [Deploying your modules](deploying-modules.md). Until you publish it, the
module works on the computer where you built it.

- When the code has changed since the last build, every command that uses the module says so and stops. This is
  about the content of `src`, `Cargo.toml`, `Cargo.lock` and `build.rs`.
- The build also warns about parameters, properties and methods without a comment, and about a resource without an
  example.
- A binary is built for the kind of system you are on, and for those that are in `artifacts` already.
  `--for linux-x86_64` adds one. On Linux and on a Mac you can build for `linux-x86_64` and
  `linux-aarch64`, and only on a Mac for `macos-aarch64`.
- Where there is no binary for the system, `caravel lint` still checks the names and types of
  parameters. `caravel apply` stops with an error.

### The parts of a resource

| Part | What it is for |
|---|---|
| The struct | The parameters. `///` comments are their documentation, `Option` and `#[serde(default)]` make one optional |
| `type Handle` | A struct with the properties and methods, or `()` for none. `changed` is always there |
| `name` | What the output says |
| `keys` | What it manages, if that is not the name. No two may be the same in one declaration, such as in a list of names |
| `writes` | The files that it writes, for [purges](#files-that-a-purge-would-delete). None, if you leave it out |
| `validate` | Refuses parameters, without looking at the system |
| `check` | Finds what differs, and changes nothing. `--check` stops here |
| `apply` | Makes the changes. Only runs if `check` found any |
| `state` | Looks up the properties, after each check and each change |
| `check_action`, `apply_action` | The same for a method, which is a field of the type `Action` in the handle |
| `TIMEOUT` | How long one of these may take. 5 minutes, if you do not set it |

In the order in which they run: Caravel first checks the names and types of the parameters, from
`description.json`. The program then reads the struct and runs `validate`, `name`, `keys` and `writes`. After that come
`check`, `apply` if there are changes and this is no run with `--check`, and `state`. `caravel lint` stops
after `writes`.

An error from any of them ends up in the output with the line of the manifest. If the program crashes, that
is one failed resource too.

Each step runs in a new process, with a fixed `PATH`, `HOME` and language, and `/` as its working directory. So
`apply` cannot use what `check` kept in memory, and environment variables of the shell are not there. Pass what
the resource needs as parameters.

The first Ctrl+C lets a change that has begun finish, as with the built-in resources, and ends anything else.
A step that takes longer than `TIMEOUT` is stopped, together with the programs it started.

### Files that a purge would delete

A `File` with `purge = true` deletes everything in its folder that its `source` does not have. If a resource writes a file
there, one would delete what the other makes, in every run. Caravel refuses that before it changes anything, also in
`caravel lint`. For the built-in resources and for those in Luau, it knows the files. A resource in Rust says them in `writes`:

```rust
fn writes(&self) -> Vec<PathBuf> {
    match self.ensure {
        Ensure::Present => vec![self.path.clone()],
        Ensure::Absent => vec![],
    }
}
```

```lua,ignore
caravel.core.File{
  path   = "/etc/nginx",
  ensure = "directory",
  source = "files/nginx",
  purge  = true,
}

caravel.web.Login{
  path     = "/etc/nginx/logins",
  user     = "blackbeard",
  password = "pieces-of-eight",
}
```

```text
error: web.Login /etc/nginx/logins at init.cvl:8: /etc/nginx/logins is declared, but /etc/nginx is purged at init.cvl:1 and its source does not have that file; add it there, or do not purge
```

| | |
|---|---|
| What to return | Files and folders that the resource creates or changes |
| What to leave out | What it removes, so everything with `ensure = "absent"` |
| Paths | Absolute, without `..` and control characters. Anything else is an error |
| Limits | 10,000 paths for each declaration, of at most 4096 bytes |
| Secrets | The paths are shown in messages, so they must not hold one |
| The system | Do not look at it: `caravel lint` calls `writes` on other machines |

- **Without `writes`, Caravel finds no conflict**, and the purge deletes the file. The next step of the module makes it again, in every run.
- Where the binary cannot run, nobody asks it. On a Mac without a binary for `macos-aarch64`, `caravel lint` says nothing about such a
  conflict. `caravel apply` on the host does, before the first change.

### Types in Rust

| In the struct | In a manifest |
|---|---|
| `String` | Text |
| `bool` | `true` or `false` |
| `u8`, `u32`, `i64` and others | A whole number in the range of that type |
| `f64` | Any number |
| `PathBuf` | A path, taken as it is. `File` refuses one that does not start with `/` |
| `ProjectPath` | A file in the project that uses the module |
| `Vec<String>` | A list of texts. With `#[serde(default)]`, an empty one if it is left out |
| `BTreeMap<String, String>` | A table with any names |
| A struct of your own | A table with these names. It needs `#[derive(Deserialize, JsonSchema)]` and `#[serde(deny_unknown_fields)]` too |
| An `enum` of your own | One of some words. `#[serde(rename_all = "lowercase")]` writes them without capitals |
| An `enum` with `#[serde(untagged)]` | One of several types, such as a number or text |
| `Ensure` | `"present"` or `"absent"` |
| `Sensitive` | `true` or `false`, for a field named `sensitive` |

`Option<...>` around any of these makes the parameter optional, and `None` if it is left out. `#[serde(default)]`
makes it optional with the default of its type. Neither says in the documentation what happens without it, so
write that in the comment.

A struct cannot have a parameter named `on_change`, or a handle a property named `changed`, as Caravel adds
those.

### What a function is told

`check`, `apply` and the functions for methods get a `Context`:

| Field | True if |
|---|---|
| `check` | This is a run with `--check` |
| `diff` | Someone asked for diffs. `File` shows them by itself |
| `pending` | This is a run with `--check`, and something before this would have changed |
| `secret` | The declaration holds a decrypted secret |
| `sensitive` | The declaration is sensitive |

`Context::default()` has all of them false, for tests.

### Changes

`check` returns a list of `Change`. Each has a property, the old value and the new one, as in
`Change::new("shell", "/bin/sh", "/bin/bash")`. The output shows them as `shell /bin/sh -> /bin/bash`, if they are
not too long, and the report has them in full. An empty list means that nothing is to be done. Do not put a
secret in one without `self.sensitive.hide(...)`.

### Helpers

`use caravel_devkit::prelude::*;` brings what most resources need. Use these rather than your own, as they are
what the built-in resources use:

- **`File`** reads and writes a file. It replaces it in one step, keeps its owner and mode, and refuses a
  path where another user could have planted a link:

  | Function | What it does |
  |---|---|
  | `File::at(path)` | Names the file. `.owner(...)`, `.group(...)`, `.mode(...)` and `.validate(...)` after it say what it should have; what you leave out is not changed |
  | `check_parameters()` | Refuses a path, mode or command that cannot be right. For `validate` |
  | `read()`, `read_bytes()` | The content as text or as bytes, or `None` if there is no file |
  | `check(ctx, content)` | The changes to get that content, owner, group and mode. Shows the diff |
  | `write(ctx, content)` | Makes them |
  | `check_permissions(ctx)` | The changes to the owner, group and mode only |
  | `remove()` | Deletes the file, if it is there |

  `.validate("nginx -t -c %s")` runs a command on the new content, and leaves the old file in place if that
  fails. A new file gets the mode `0644` unless you set one. If the declaration holds a decrypted secret, every user
  can read the file and you did not set a mode, `check` gives a warning, as the `File` in core does. So give your
  resource a parameter for the mode or the group, or whoever uses it has no way to act on that warning.
- **`ctx.warn(text)`** prints a warning, for something that is probably wrong but may be meant. The run goes on. It is
  also printed if the declaration is `sensitive`, so leave out what that is about. Decrypted secrets are hidden in it.
- **`clean_command`** and **`command::run_ok`** run a program with a fixed `PATH` and language, and stop it
  after a time:

  ```rust
  let output = command::run_ok(clean_command("nginx").arg("-t"), command::MINUTES)?;
  ```

  `run_ok` fails if the program does, with what it printed. `command::run` leaves that to you. Never use
  `std::process::Command` without them: the program would get the environment of whoever runs Caravel, and could
  go on for ever.

- **`Sensitive`** as the type of a field named `sensitive` adds that metaparameter with its documentation.
  It hides diffs and what `File` says. For your own messages and changes, use
  `self.sensitive.hide(&self.password)`. If you have none, Rust warns that the field is never read. Write
  `#[allow(dead_code)]` above it.
- **`ProjectPath`** is a path that starts at the project of whoever uses the module, like `Path` in Luau.
- **`ctx.need(...)`** is for something that must exist. With `--check`, it allows for what an earlier
  resource would have made.

A resource without `sensitive` cannot be given a [secret](secrets.md): the declaration fails.

What the program prints is shown in the output, unless the declaration is sensitive. So `println!` and
`dbg!` are fine while you look for a mistake.

`Login::declare(json!({ ... }))` makes a declaration in a test, for `cargo test`. [`caravel module test`](#tests-of-a-module-in-rust) runs these tests too.

### Things to know

- **It runs as root**, or as whoever runs Caravel, like the rest of the module. A binary is harder
  to read than Luau. If you use one from someone else, you trust them, or build it yourself from its source.
- Caravel does not run a binary that is not the one that was built here, or for a module from git, the one whose
  SHA-256 is in `Caravel.lock`. Nor one that another user could have
  changed: the module's folder, `artifacts` and the binary must belong to root, to whoever runs Caravel or to the
  owner of the module's folder, and must not be writable for every user. That protects against accidents and other users of the machine, not against whoever wrote the
  module.
- The binaries for Linux work on every distribution. They find users and groups in `/etc/passwd` and
  `/etc/group` only, not those from LDAP.
- They must be on a file system that allows running them. If the cache is on one that is mounted with
  `noexec`, set `cache_dir` in the [settings](../reference/config-toml.md) of the machine.

## Sharing a module

To use a module in several projects, give it a git repository of its own, with its files at the top:

```text
caravel-apache/
  Caravel.toml             says that this is a module
  VirtualHost.cvl          caravel.apache.VirtualHost
  templates/vhost.conf.tmpl
  docs/VirtualHost.md      written by `caravel module build`
```

One with resources in Rust also has [these files](#the-files), and its binaries come from releases. [Deploying your
modules](deploying-modules.md) explains that, step by step.

A [Caravel server](deploying-modules.md#publish-to-a-caravel-server) of your own can keep modules too. In `Caravel.toml` of the project, such a
module has `server` in place of `git`:

```toml
[dependencies]
apache = { server = "caravel.example.org", tag = "v1.2.0" }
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
caravel lint
```

The first writes a page for each resource to the `docs` folder, as in `docs/VirtualHost.md`, which you commit with your code. GitHub, GitLab and others show them as they are, so there is no website to
set up. Once a page is pushed, editors link to it at the top of the resource's documentation.

The second also runs the examples in your comments, so each must work by itself.
`caravel init --ci github` has GitHub [do that](projects.md#check-code-in-git-and-ci) on every push.

Then push the commit, and publish a version for others to use. This makes the tag `v1.0.0` in git and pushes it, or sends the module to your Caravel server, or both.
[Deploying your modules](deploying-modules.md#publish-a-version) has the details.

```sh
git push origin main
caravel module publish --tag v1.0.0
```

To try a change in a project before you push it, point the project to your copy for a while:

```toml
[dependencies]
apache = { path = "../caravel-apache" }
```
