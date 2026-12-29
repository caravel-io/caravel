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
caravel init site --ci none
cd site
```

```text
created site/Caravel.toml
created site/init.cvl
created site/files/motd
created site/templates/hello.tmpl
created site/data/common.cvl
created site/.gitattributes
```

- `Caravel.toml` holds settings and marks the top of the project, called its **base**.
- `init.cvl` is where Caravel starts when you apply the whole directory.
- `files` is for files to copy as they are, and `templates` for files with gaps to fill in.
- `data/common.cvl` holds values shared by every host.
- `.gitattributes` has GitHub highlight your code.

`motd` and `hello.tmpl` are only examples. You can delete them after step 5, when nothing
uses them any more.

You apply a project by naming its directory. From inside it, that is `.`:

```sh
caravel apply . --check
```

Every path inside the project starts from the base, whichever file it is written in.

## Step 2: Put the data in one place

Replace the starter code in `data/common.cvl` with a list of sites:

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

## Step 4: Write the profiles

A **profile** sets up one thing. This project gets two: nginx itself, and the sites it serves.
Make a folder for them:

```sh
mkdir -p manifests/profile manifests/role
```

Create `manifests/profile/nginx.cvl`:

```lua
-- manifests/profile/nginx.cvl
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}

-- Left over from Tutorial 1.
local old = cvl.File{
  path = "/etc/nginx/conf.d/hello.conf",
  ensure = "absent",
}

local nginx = cvl.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
  reload_if = { old.changed },
}

return { nginx = nginx }
```

Most of this is from Tutorial 1. What is new:

- `hello.conf` is removed with `ensure = "absent"`. Leaving it out of the code would not
  remove it: Caravel only looks after what you declare.
- `return` hands the service to other files, so that they can reload it.

Then create `manifests/profile/sites.cvl`:

```lua,ignore
-- manifests/profile/sites.cvl
local cvl = caravel.core
local web = require("manifests/profile/nginx")
local data = require("data/common")

cvl.File{
  path = "/var/www",
  ensure = "directory",
}

for _, site in ipairs(data.sites) do
  local root = `/var/www/{site.name}`
  cvl.File{
    path = root,
    ensure = "directory",
  }
  cvl.File{
    path = `{root}/index.html`,
    content = `<h1>{site.title}</h1>\n<p>Served by {facts.network.hostname}</p>\n`,
  }
end

cvl.File{
  path = "/etc/nginx/conf.d/sites.conf",
  template = "templates/sites.conf.tmpl",
  vars = { sites = data.sites },
  on_change = web.nginx.reload,
}
```

- `require("data/common")` runs `data/common.cvl` and gives you what it returned. Leave off
  the `.cvl`.
- The sites need nginx, so this profile requires the other one. `web.nginx` is the service
  that it returned.
- The service is in another file, and declared already, so `reload_if` cannot be used for this file. `on_change = web.nginx.reload`
  works the other way round: the file says what to do when it changes. There are no parentheses after `reload`, as you
  are giving Caravel something to run later, not running it now.
- `for _, site in ipairs(data.sites) do` repeats the lines up to `end` for each site.
- `template` names the template, and `vars` holds the values it may use.
- However many files ask for it with `on_change`, nginx is reloaded once, at the end of the run.

## Step 5: Write the role

A **role** is what a machine is for, such as "web server". It is only a list of profiles.
Create `manifests/role/web.cvl`:

```lua,ignore
-- manifests/role/web.cvl
require("manifests/profile/nginx")
require("manifests/profile/sites")
```

Both files here ask for the nginx profile. That is fine: a file runs only the first time.

A role is a manifest that you can apply, so this project no longer needs its `init.cvl`:

```sh
rm init.cvl
```

The same project can now go on every machine, and each applies the role it needs.

## Step 6: Check and apply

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
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.5.0)
changed: File /etc/nginx/conf.d/hello.conf (removed)
changed: Service nginx (reloaded)
changed: File /var/www/blog (created)
changed: File /var/www/blog/index.html (created)
changed: File /var/www/docs (created)
changed: File /var/www/docs/index.html (created)
changed: File /etc/nginx/conf.d/sites.conf (created)
changed: Service nginx (reloaded)
10 resources: 2 unchanged, 8 changed in 2.2 s
```

nginx is reloaded twice this time: by `reload_if` as soon as the old file is gone, and by `on_change` at the end, when the new
file is there.

Look at `/etc/nginx/conf.d/sites.conf` to see what the template became, and try both sites:

```sh
curl http://localhost:8080/
curl http://localhost:8008/
```

## Step 7: Add a site

This is where the work pays off. Add one line to the list in `data/common.cvl`:

```lua,ignore
    { name = "shop", port = 8009, title = "Provisions" },
```

Preview and apply as before. The directory, the page, the
settings and the reload all follow from that one line.

## Step 8: Keep it in Git

Put the whole directory in Git. Anyone can then see what your machines should look like, and who
changed what, and you can go back. If your machine has no `git`, install it with `apt` or `dnf`.

```sh
git init -b main
git config user.name "Ada"
git config user.email "ada@example.org"
git add .
git commit -m "A web server with three sites"
```

The code is now in Git on this one machine. [Tutorial 5](tutorial-servers.md) puts it where several
servers can get it.

## What you learned

- A project keeps data, templates and manifests apart, joined by `require`.
- Profiles hold the resources, and a role lists the profiles a machine needs.
- Templates build files from data. `vars` is what they can see.
- Removing something takes `ensure = "absent"`.
- `caravel validate` finds mistakes without touching the system.

[Roles and profiles](roles.md) says more about this layout.

Next, [Tutorial 3](tutorial-secrets.md) adds a password without writing it in plain text.
