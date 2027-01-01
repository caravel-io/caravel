# Using modules

A module adds resources, such as `caravel.apache.VirtualHost`. They work like the built-in ones: wrong parameters are errors, `--check` and
`on_change` work, and your editor completes and documents them. This page is about modules that somebody made already. To make one yourself, see
[Writing modules](modules.md).

## Add a module from git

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

**A module can do anything on your hosts, as root.** So it is best to read its code before you use it, and again
before you update it.

## Versions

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

A [Caravel server](deploying-modules.md#publish-to-a-caravel-server) of your own can keep modules too. In `Caravel.toml` of the project, such a
module has `server` in place of `git`:

```toml
[dependencies]
apache = { server = "caravel.example.org", tag = "v1.2.0" }
```

If a repository holds several modules, `--dir modules/motd` says which folder to use. `--name`
gives a module another name in your project.

## Access of hosts to modules

Each host downloads a module once, the first time it needs that commit. So it needs `git`, and must
be able to reach the repository. For a private one, use an address such as
`git@github.com:example/caravel-motd.git`, and give the user who runs Caravel, often root, an SSH key
that can read it. Put the server in that user's `known_hosts` too, as Caravel cannot ask.

That is enough for a module in Luau. The binaries of a module in Rust come from a release, which has to be public. If its repository is private, publish the
module on [a Caravel server](deploying-modules.md#publish-to-a-caravel-server): hosts that have joined get all of it from there, and need no key.

Downloads are kept in `/var/cache/caravel` for root, and in `~/.cache/caravel` for others. To keep
them elsewhere, set `cache_dir` in the [settings](../reference/config-toml.md) of the machine. Downloads that no
run has used for 90 days are deleted when another module is downloaded, and you can delete the whole folder at any time.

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
