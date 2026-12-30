# Tutorial 2: From one file to a project

One file is fine for one small server. In this tutorial you turn it into a **project**: a
directory where code, data and templates each have their place. The project will serve
several sites, and will work for more than one kind of host.

It takes about 20 minutes and carries on from [Tutorial 1](tutorial.md), on the same
machine, still as root.

## Step 1: Start the project

Run this. When it asks what you are making, press Enter for a project:

```sh
cd ~/tutorial
caravel init tortuga --ci none
cd tortuga
```

```text
created tortuga/Caravel.toml
created tortuga/init.cvl
created tortuga/files/motd
created tortuga/templates/hello.tmpl
created tortuga/data/common.cvl
created tortuga/.gitattributes
```

- `Caravel.toml` holds settings and marks the top of the project, called its **base**.
- `init.cvl` is where Caravel starts when you apply the whole directory.
- `files` is for files to copy as they are, and `templates` for files with gaps to fill in.
- `data/common.cvl` holds values shared by every host.
- `.gitattributes` has GitHub highlight your code.

You apply a project by naming its directory. From inside it, that is `.`, and Caravel runs `init.cvl`:

```sh
caravel apply . --check
```

Every path inside the project starts from the base, whichever file it is written in.

What you just saw was an example, to show how the parts fit together. You will write your own manifests, so delete it:

```sh
rm init.cvl files/motd templates/hello.tmpl
```

From here on, you name the manifest to apply instead of the directory.

## Step 2: Put the data in one place

Replace what is in `data/common.cvl` with a list of sites:

```lua
-- data/common.cvl
return {
  sites = {
    { name = "blog", port = 8080, title = "The ship's log" },
    { name = "docs", port = 8008, title = "Charts and maps" },
  },
}
```

This file only describes *what* you want. `return` hands the table to whoever asks for it.

## Step 3: Write a template

Each site needs its own `server` section in the nginx settings. A **template** is a text
file with gaps to fill in. Templates go in the `templates` directory.

Create `templates/sites.conf.tmpl`:

```text
<%# templates/sites.conf.tmpl %>
# Managed by Caravel. Changes made here will be overwritten.
<% for _, site in ipairs(sites) do %>
server {
  listen <%= site.port %>;
  root /var/www/<%= site.name %>;
}
<% end %>
```

- `<%= ... %>` is replaced by a value.
- `<% ... %>` runs code. Here it repeats the `server` section for every site.
- `<%# ... %>` is a note that does not appear in the result.

## Step 4: Write a profile

A **profile** sets up one thing completely. The first one is for the web server: nginx, its settings and the sites it serves.
Make folders for profiles, and for the roles of step 6:

```sh
mkdir -p manifests/profile manifests/role
```

Create `manifests/profile/web.cvl`:

```lua,ignore
-- manifests/profile/web.cvl
local cvl = caravel.core
local data = require("data/common")

cvl.Package{
  name = "nginx",
}

-- Left over from Tutorial 1. We do not want this file any more, so
-- `ensure = "absent"` deletes it.
local old = cvl.File{
  path   = "/etc/nginx/conf.d/hello.conf",
  ensure = "absent",
}

cvl.File{
  path   = "/var/www",
  ensure = "directory",
}

for _, site in ipairs(data.sites) do
  local root = `/var/www/{site.name}`
  cvl.File{
    path   = root,
    ensure = "directory",
  }
  cvl.File{
    path    = `{root}/index.html`,
    content = `<h1>{site.title}</h1>\n<p>Served by {facts.network.hostname}</p>\n`,
  }
end

local conf = cvl.File{
  path     = "/etc/nginx/conf.d/sites.conf",
  template = "templates/sites.conf.tmpl",
  vars     = { sites = data.sites },
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { old.changed, conf.changed },
}
```

It has the same order as in Tutorial 1: the package, then its files, then the service. What is new:

- `require("data/common")` runs `data/common.cvl` and gives you what it returned. Leave off
  the `.cvl`.
- `hello.conf` is removed with `ensure = "absent"`. Leaving it out of the code would not
  remove it: Caravel only looks after what you declare.
- `for _, site in ipairs(data.sites) do` repeats the lines up to `end` for each site.
- `template` names the template, and `vars` holds the values it may use.
- `reload_if` has two files now. If any of them changed, nginx is reloaded, once.

A profile is a manifest too, so you can see at once what it would do:

```sh
caravel apply manifests/profile/web.cvl --check --diff
```

Nothing changes yet. You apply it in step 7, together with the rest.

## Step 5: Write a second profile

The sites need a backup. Say that a backup server logs in to this machine every night, and copies them. For that, it needs an account here,
and an SSH key to log in with. An account that is for a program and not for a person is called a **service account**.

An SSH key has two halves. The backup server keeps the private one, and this machine gets the public one. There is no backup server here, so make
the key yourself, and show the public half:

```sh
ssh-keygen -q -t ed25519 -N "" -C backup-server -f ~/backups_key
cat ~/backups_key.pub
```

Create `data/backups.cvl`, with the line that you just saw between the quotes:

```lua
-- data/backups.cvl
return {
  key = "ssh-ed25519 AAAA... backup-server",
}
```

Then the profile, `manifests/profile/backups.cvl`:

```lua,ignore
-- manifests/profile/backups.cvl
local cvl = caravel.core
local data = require("data/backups")

cvl.User{
  name    = "backups",
  comment = "The backup server logs in with this",
  shell   = "/bin/bash",
}

cvl.AuthorizedKey{
  user = "backups",
  key  = data.key,
}
```

- `User` creates the account, with a home directory. It has no password, so nobody can log in with one.
- `AuthorizedKey` lets whoever has the private half of the key log in as that user. It comes after the user, who has to exist first.

This profile knows nothing about nginx, and the other one nothing about backups. So you can use each of them on any machine.

## Step 6: Write the role

A **role** is what a machine is for, such as "web server". Ideally, it is simply a list of profiles, with no other
Caravel code in it. That is a convention, which Caravel does not enforce, so you can break it if you need to.

Create `manifests/role/web.cvl`:

```lua,ignore
-- manifests/role/web.cvl
require("manifests/profile/web")
require("manifests/profile/backups")
```

The role is the one place where profiles are put together. A profile does not `require` another one, so these two lines tell you
all that the machine gets, and in which order.

The same project can now go on every machine, and each applies the role it needs. That is why it has no `init.cvl`, which
would be the same for all of them.

## Step 7: Check and apply

First look for mistakes. This does not look at the system or change it:

```sh
caravel validate manifests/role/web.cvl
```

```text
manifests/role/web.cvl is valid for web1 (this machine)
```

Then preview, and apply:

```sh
caravel apply manifests/role/web.cvl --check --diff
caravel apply manifests/role/web.cvl
```

```text
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.7.0)
changed: File /etc/nginx/conf.d/hello.conf (removed)
changed: File /var/www/blog (created)
changed: File /var/www/blog/index.html (created)
changed: File /var/www/docs (created)
changed: File /var/www/docs/index.html (created)
changed: File /etc/nginx/conf.d/sites.conf (created)
changed: Service nginx (reloaded)
changed: User backups (created)
changed: AuthorizedKey backups: backup-server (created)
11 resources: 2 unchanged, 9 changed in 1.2 s
```

Two files of nginx changed, and it was reloaded once, after both.

Look at `/etc/nginx/conf.d/sites.conf` to see what the template became, and try both sites:

```sh
curl http://localhost:8080/
curl http://localhost:8008/
```

The backup server could log in now, if this machine lets anybody in with SSH. A container does not, until
[Tutorial 5](tutorial-servers.md) sets that up. The key is in place already:

```sh
cat ~backups/.ssh/authorized_keys
```

## Step 8: Add a site

This is where the work pays off. Add one line to the list in `data/common.cvl`:

```lua,ignore
    { name = "shop", port = 8009, title = "Provisions" },
```

Preview and apply as before. The directory, the page, the
settings and the reload all follow from that one line.

## Step 9: Keep it in Git

Put the whole directory in Git. It keeps a history of every change, with who made it and why, and you can
always go back to an earlier version. Your code says a lot about your machines, so keep the repository
private. If your machine has no `git`, install it with `apt` or `dnf`.

```sh
git init -b main
git config user.name "Anne"
git config user.email "anne@example.org"
git add .
git commit -m "A web server with three sites"
```

The code is now in Git on this one machine. [Tutorial 5](tutorial-servers.md) puts it where several
servers can get it.

## What you learned

- A project keeps data, templates and manifests apart, joined by `require`.
- A profile sets up one thing completely, and does not need other profiles.
- A role lists the profiles that a machine gets.
- Templates build files from data. `vars` is what they can see.
- Removing something takes `ensure = "absent"`.
- `caravel validate` finds mistakes without touching the system.

[Roles and profiles](roles.md) says more about this layout.

Next, [Tutorial 3](tutorial-secrets.md) adds a password without writing it in plain text.
