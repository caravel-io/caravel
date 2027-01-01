# Tutorial: Your first module

You have written nearly the same code twice, and are about to do it a third time. In this tutorial
you turn it into a **module**: a resource of your own, `caravel.backup.Folder`, that backs up a
folder every day. You give it documentation, put it in a git repository of its own, and release a
second version of it.

It takes about 30 minutes. You need to know [resources](resources.md) and have some idea of
[git](https://git-scm.com/book/en/v2/Getting-Started-What-is-Git%3F). No other tutorial is needed
first.

## Before you start

Use a machine you can throw away, such as
[a container to practice in](installation.md#in-a-container-for-practice), which has everything you
need. On another machine, you need Linux with systemd, `git` and
[Caravel](installation.md). Work as root.

Make two folders with something in them to back up:

```sh
mkdir -p /opt/shop /opt/wiki
echo "3 anchors" > /opt/shop/orders.txt
echo "Welcome aboard" > /opt/wiki/home.txt
```

## Step 1: Write it twice

Start an empty project:

```sh
cd ~
caravel init backups --bare
cd backups
```

`--bare` leaves out the folders of a larger project, so there is only `Caravel.toml`. Create `init.cvl` in the same folder:

**`init.cvl`**

```lua
local cvl = caravel.core

cvl.File{
  path   = "/opt/backups",
  ensure = "directory",
  mode   = "0700",
}

cvl.File{
  path   = "/opt/backups/shop",
  ensure = "directory",
}
cvl.Timer{
  name     = "backup-shop",
  command  = "tar -czf /opt/backups/shop/$(date +%F).tar.gz -C /opt/shop .",
  schedule = "daily",
}

cvl.File{
  path   = "/opt/backups/wiki",
  ensure = "directory",
}
cvl.Timer{
  name     = "backup-wiki",
  command  = "tar -czf /opt/backups/wiki/$(date +%F).tar.gz -C /opt/wiki .",
  schedule = "daily",
}
```

A [`Timer`](../reference/timer.md) runs a command on a schedule. This one packs a folder into a file
named after the date, such as `2026-12-27.tar.gz`.

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /opt/backups (created)
changed: File /opt/backups/shop (created)
changed: Timer backup-shop (created)
changed: File /opt/backups/wiki (created)
changed: Timer backup-wiki (created)
5 resources: 5 changed
```

You need not wait until midnight to see if it works. Start one by hand, and look in the file it made:

```sh
systemctl start backup-shop
tar -tzf /opt/backups/shop/*.tar.gz
```

```text
./
./orders.txt
```

It works, but each folder takes 9 lines that are almost the same. Fixing a mistake in one means
remembering the other.

## Step 2: Make a module

```sh
caravel module new-resource backup.Folder
```

```text
created modules/backup/Folder.cvl
added backup to [dependencies] in Caravel.toml
use it as caravel.backup.Folder
how to write modules: https://caravel-io.github.io/caravel/guide/modules/#writing-a-module
```

`backup` is the module, and `Folder` a resource in it. A module can have several, each in a file of
its own whose name starts with a capital letter.

The new file has starter code that works, with comments that explain it. Have a look at it, then
replace the starter code with this:

**`modules/backup/Folder.cvl`**

```lua,ignore
--- A folder that is backed up every day.
---
--- ```lua
--- caravel.backup.Folder{
---   name   = "shop",
---   source = "/opt/shop",
--- }
--- ```
export type Params = {
  --- Short name of the backup, such as `"shop"`.
  name: string,
  --- Folder to back up.
  source: string,
}

return function(p: Params)
  local to = "/opt/backups/" .. p.name

  caravel.core.File{
    path   = to,
    ensure = "directory",
  }
  caravel.core.Timer{
    name     = "backup-" .. p.name,
    command  = `tar -czf {to}/$(date +%F).tar.gz -C {p.source} .`,
    schedule = "daily",
  }
end
```

It has two parts:

- **`Params`** lists the parameters, each with its type. `string` is text. The lines with three
  dashes are the documentation: above `Params` for the resource, and above each parameter for that
  one. The part between the backticks is an example of how to use it. These comments are what your
  editor shows when someone hovers over `Folder` or one of its parameters, and what the module's
  documentation is made from. So it is worth writing useful ones, as here: say what each
  parameter is for, with an example of a value, and what it defaults to if it is optional.
- **The function** runs each time someone declares a `Folder`. `p` has the parameters they set, so
  `p.name` is `"shop"`. What it declares is what you wrote by hand in step 1.

## Step 3: Use it

Now `init.cvl` can be much shorter. Replace everything in it:

**`init.cvl`**

```lua,ignore
caravel.core.File{
  path   = "/opt/backups",
  ensure = "directory",
  mode   = "0700",
}

caravel.backup.Folder{
  name   = "shop",
  source = "/opt/shop",
}

caravel.backup.Folder{
  name   = "wiki",
  source = "/opt/wiki",
}
```

There is no `require`. A module that is listed in `Caravel.toml` is there in every manifest, and
`new-resource` listed it for you.

```sh
caravel apply . --verbose
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
unchanged: File /opt/backups at init.cvl:1
unchanged: File /opt/backups/shop in backup.Folder shop at modules/backup/Folder.cvl:19
unchanged: Timer backup-shop in backup.Folder shop at modules/backup/Folder.cvl:23
unchanged: File /opt/backups/wiki in backup.Folder wiki at modules/backup/Folder.cvl:19
unchanged: Timer backup-wiki in backup.Folder wiki at modules/backup/Folder.cvl:23
5 resources: 5 unchanged, 0 changed
```

Nothing changed, and that is what you want: the new code describes the same machine as the old. This
is a safe way to turn any code into a module. `--verbose` also lists what is unchanged, and `in
backup.Folder shop` says which declaration each resource comes from.

`/opt/backups` stayed in the manifest, as it does not belong to one backup but holds all of them. You could also declare
it in `Folder`. It would then be declared once for `shop` and once for `wiki`, which is fine: the second time, there is
nothing left to do.

Does it still repair things? Break something, and apply again:

```sh
rm -r /opt/backups/wiki
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /opt/backups/wiki (created) in backup.Folder wiki
5 resources: 4 unchanged, 1 changed
```

## Step 4: Add an optional parameter

The wiki changes all day, so it needs a backup every hour. For that, the module gets another parameter. In
`modules/backup/Folder.cvl`, add this below `source: string,`:

```lua,ignore
  --- When to make a backup, such as `"hourly"`. Defaults to `"daily"`.
  schedule: string?,
```

The `?` makes it optional. If nobody sets it, `p.schedule` is `nil`, so the function has to say what
to use then. Further down, change `schedule = "daily",` to:

```lua,ignore
    schedule = p.schedule or "daily",
```

Then use it. In `init.cvl`, add this line below `source = "/opt/wiki",`:

```lua,ignore
  schedule = "hourly",
```

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Timer backup-wiki (/etc/systemd/system/backup-wiki.timer content) in backup.Folder wiki
5 resources: 4 unchanged, 1 changed
```

Only the wiki changed. The shop does not set `schedule`, so it is still backed up daily.

(A backup made on the same day replaces the one before, as the file has the same name.)

## Step 5: Make a mistake

Misspell `schedule` as `shcedule` in `init.cvl`. This time, check the code without applying it:

```sh
caravel lint
```

```text
error: backup.Folder wiki at init.cvl:12: unknown field `shcedule`, expected one of `name`, `source`, `schedule`
```

You wrote no code for this. Caravel knows the parameters from `Params`, so whoever uses your module
gets the same help as with a built-in resource. Correct the spelling again.

## Step 6: Read its documentation

Your comments are now a page of documentation:

```sh
caravel module docs backup
```

The part about parameters looks like this:

```text
| `name` | string | **Required.** Short name of the backup, such as `"shop"`. |
| `source` | string | **Required.** Folder to back up. |
| `schedule` | string | When to make a backup, such as `"hourly"`. Defaults to `"daily"`. |
```

In an [editor with Caravel set up](editor.md), the same text appears when you hover over
`caravel.backup.Folder`. To write it to a file that people can read on GitHub or GitLab, run:

```sh
caravel module build backup
```

```text
wrote modules/backup/docs/Folder.md
```

A page like this is easily forgotten. See what happens: the first line of `Folder.cvl` says `every
day`, which is no longer true. Change it to `on a schedule`, and run:

```sh
caravel lint
```

```text
error: the documentation of backup is out of date: run `caravel module build backup`
```

Do what it says, and check again:

```sh
caravel module build backup
caravel lint
```

```text
wrote modules/backup/docs/Folder.md
no mistakes found in .
```

`caravel lint` also ran the example in your comment, so you know that it works.

## Step 7: Give it a repository

So far only this project can use the module. To share it, give it a git repository of its own.
Start one, beside the project:

```sh
cd ~
caravel init caravel-backup --module backup --yes
cd caravel-backup
cp -r ~/backups/modules/backup/* .
caravel lint
```

```text
created caravel-backup/Caravel.toml
created caravel-backup/.gitattributes
no mistakes found in .
```

You need no `new-resource` here, as you copied the one you have. The new `Caravel.toml` says that this
folder is a module, and what it is called:

```sh
cat Caravel.toml
```

```text
caravel = ">=0.9"

[module]
name = "backup"
```

If git does not know you yet, tell it who you are:

```sh
git config --global user.name "Your Name"
git config --global user.email "you@example.com"
```

Then commit the module, and give this version a name with a **tag**:

```sh
git init -q -b main
git add .
git commit -q -m "Back up a folder on a schedule"
git tag v1.0.0
```

Now it needs a place where others can get it, such as GitHub, GitLab or your own git server. Create an empty
repository there, called `caravel-backup`, and push the module and its tag to it:

```sh
git remote add origin <address of the repository>
git push -q origin main v1.0.0
```

The address is the one that you would use for `git clone`. If you only want to practice, you can use a folder on this machine in place of a server. Make it with `git init -q --bare -b main ~/caravel-backup.git`, and
use `/root/caravel-backup.git` as the address. Where this tutorial shows what Caravel prints, it is `https://github.com/example/caravel-backup.git`.

## Step 8: Use it from its repository

Go back to the project. Delete its own copy of the module:

```sh
cd ~/backups
rm -r modules
```

`Caravel.toml` still points to that copy. Open the file, and delete this line:

```toml
backup = { path = "modules/backup" }
```

Then add the module from git:

```sh
caravel module add <address of the repository> --tag v1.0.0
```

```text
added backup v1.0.0 (3f1c2ab) to Caravel.toml and Caravel.lock
use it as caravel.backup.Folder
```

The code in brackets is the start of the **commit**: the exact contents that git had under that tag.
Yours is different. Look at both files:

```sh
cat Caravel.toml Caravel.lock
```

```text
caravel = ">=0.9"

[dependencies]
backup = { git = "https://github.com/example/caravel-backup.git", tag = "v1.0.0" }
# Written by `caravel module add` and `caravel module update`. Commit this file.

[dependencies.backup]
git = "https://github.com/example/caravel-backup.git"
tag = "v1.0.0"
commit = "3f1c2ab5a9e1f0c7d2b84e6a1390c5d7f8e2b461"
```

`Caravel.toml` is yours: it says which version you want. `Caravel.lock` is written by Caravel, and has
the commit. Every server runs exactly that commit, even if someone moves the tag later.

Your manifest did not change, and neither does the machine:

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
5 resources: 5 unchanged, 0 changed
```

## Step 9: Release a new version

The backups pile up. Version 1.1.0 of the module will delete old ones, for those who ask for it.

Work on the module in its own repository:

```sh
cd ~/caravel-backup
```

In `Folder.cvl`, add a parameter below `schedule: string?,`. It is a number this time, and has no
default:

```lua,ignore
  --- Delete backups that are older than this many days. All are kept if it is not set.
  keep: number?,
```

Then replace the function, from `return function` to the end of the file, with this:

```lua,ignore
return function(p: Params)
  local to = "/opt/backups/" .. p.name
  local command = `tar -czf {to}/$(date +%F).tar.gz -C {p.source} .`
  if p.keep then
    command = command .. ` && find {to} -name '*.tar.gz' -mtime +{p.keep} -delete`
  end

  caravel.core.File{
    path   = to,
    ensure = "directory",
  }
  caravel.core.Timer{
    name     = "backup-" .. p.name,
    command  = command,
    schedule = p.schedule or "daily",
  }
end
```

`..` joins two texts, so this adds a second command to the end of the first. Without `keep`, the command is the same as before, so nothing
changes for people who already use the module. That is why this is 1.1.0 and not 2.0.0.

Write the page again, check, commit, tag and push:

```sh
caravel module build
caravel lint
git commit -q -a -m "Add keep, to delete old backups"
git tag v1.1.0
git push -q origin main v1.1.0
```

```text
wrote docs/Folder.md
no mistakes found in .
```

## Step 10: Move to the new version

Nothing has changed for the project yet. It uses v1.0.0 until you say otherwise. Go back to it:

```sh
cd ~/backups
```

In `Caravel.toml`, change `v1.0.0` to `v1.1.0`, and apply:

```sh
caravel apply .
```

```text
error: backup is v1.1.0 in Caravel.toml but v1.0.0 in Caravel.lock; run `caravel module update backup`
```

Caravel never moves to other code by itself. A module can do anything on your servers, so first read
what is new in it. Then do what the message says:

```sh
caravel module update backup
```

```text
updated: backup v1.0.0 (3f1c2ab) -> v1.1.0 (a90d4e7)
```

Now use the new parameter. In `init.cvl`, add this line below `source = "/opt/shop",`:

```lua,ignore
  keep = "7",
```

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
failed: backup.Folder shop at init.cvl:7: keep must be a number
1 resource: 0 changed, 1 failed
```

The quotes make it text, and you said that `keep` is a number. Change it to `keep = 7,` and apply
again:

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Timer backup-shop (/etc/systemd/system/backup-shop.service content) in backup.Folder shop
5 resources: 4 unchanged, 1 changed
```

To see it work, make a backup that looks 10 days old, and start the timer's command:

```sh
touch -d "10 days ago" /opt/backups/shop/old.tar.gz
systemctl start backup-shop
ls /opt/backups/shop
```

```text
2026-12-27.tar.gz
```

The old one is gone, and today's is there.

## Step 11: Test it in a container

`caravel lint` runs your example, but changes nothing, so it cannot tell whether the module works. `caravel module test` applies the example in a new
container, twice. The second time must change nothing. With Docker, the container is privileged, as systemd needs that, so only test modules that you trust.

This step needs [Docker](https://docs.docker.com/get-started/get-docker/) or Podman, so do it on your own computer, with [Caravel](installation.md) and `git`. On Windows, you can use [WSL](installation.md) for this. It does not work inside the
container that you practice in. If your repository is a folder in that container, first copy it to your computer with `docker cp web1:/root/caravel-backup.git .`, and use
`caravel-backup.git` as the address. Get the module from its repository:

```sh
git clone <address of the repository>
cd caravel-backup
caravel module test
```

```text
preparing debian:13
failed: backup.Folder on debian:13: it does not work:
  applying code from -e on 3c4bc1a8864e (Debian 13, caravel 0.9.0)
  failed: File /opt/backups/shop at Folder.cvl:29: parent directory /opt/backups does not exist
    in backup.Folder shop at -e:1
  1 resource: 0 changed, 1 failed in 6 ms
0 of 1 examples passed
```

The module relies on a folder that it does not make. You did not notice, as your project declares `/opt/backups` itself. Somebody else would.

You could have the module declare the folder. Here, say instead what has to be there first, in `tests/setup.cvl`. It is applied in the container before the example:

**`tests/setup.cvl`**

```lua
caravel.core.File{
  path   = "/opt/backups",
  ensure = "directory",
  mode   = "0700",
}
```

```sh
caravel module test
```

```text
preparing debian:13
passed: backup.Folder on debian:13
1 of 1 examples passed
```

Tell the people who use the module too. Add this line to the comment at the top of `Folder.cvl`, above the example:

```lua,ignore
--- The folder `/opt/backups` must be there.
```

Then write the page again, and commit:

```sh
caravel module build
git add .
git commit -q -m "Test the module, and say what it needs"
git push
```

Those who use the module get this with its next version.

To test on another system too, name both: `caravel module test --image debian:13 --image rockylinux:9`. [Testing it in a
container](modules.md#test-a-module-in-a-container) has the rest.

## What you learned

- A module is a file with `Params` and a function that declares other resources.
- The types in `Params` catch mistakes, and the comments become the documentation.
- After turning code into a module, applying it should change nothing.
- `caravel module build` writes the pages, and `caravel lint` says when they are out of date.
- `caravel module test` applies the examples in a container, and finds what a module needs but does not say.
- The version of a module that you want is in `Caravel.toml`, and the exact commit of that version is in `Caravel.lock`. Both of these files belong in git.

[Writing modules](modules.md) explains everything a module can have, such as [other
types](modules.md#types-of-parameters), [files of its own](modules.md#files-in-a-module) and [methods](modules.md#methods-of-a-resource).

`caravel init --ci github`, or `gitlab`, has every push to the module's repository checked. On GitHub, that includes the test in a container. The
tutorial [Checking every change with GitHub Actions](tutorial-ci.md) shows how that works.

When combining resources is not enough, [write one in Rust](tutorial-rust-module.md).

To practice, let the module return a method `run`, so that a manifest can write
`on_change = shop.run` to make a backup when a file changes. A `Timer` has a
[`run` method](../reference/timer.md#methods) already, so all you need is a `Returns` type and a
`return`.

When you are done, `docker rm -f web1` on your own computer deletes the container. On another
machine, stop the timers and delete the folders in `/opt`.
