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
next: caravel apply site --check --diff
```

- `Caravel.toml` holds settings and marks the top of the project, called its **base**.
- `init.cvl` is where Caravel starts.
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

## Step 4: Write the role

A **role** is what a machine is for, such as "web server". Make a directory for them:

```sh
mkdir roles
```

Then create `roles/web.cvl`:

```lua,ignore
-- roles/web.cvl
local cvl = caravel.core

return function(sites)
  cvl.Package{
    name = "nginx",
    refresh = true,
  }

  local nginx = cvl.Service{
    name = "nginx",
    ensure = "running",
    enable = true,
  }

  cvl.File{
    path = "/var/www",
    ensure = "directory",
  }

  for _, site in ipairs(sites) do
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

  -- Left over from Tutorial 1.
  cvl.File{
    path = "/etc/nginx/conf.d/hello.conf",
    ensure = "absent",
    on_change = nginx.reload,
  }

  cvl.File{
    path = "/etc/nginx/conf.d/sites.conf",
    template = "templates/sites.conf.tmpl",
    vars = { sites = sites },
    on_change = nginx.reload,
  }
end
```

Most of this is from Tutorial 1. What is new:

- The file returns a **function** that is given the list of sites. Nothing happens until
  someone calls it.
- `for _, site in ipairs(sites) do` repeats the lines up to `end` for each site.
- `template` names the template, and `vars` holds the values it may use.
- `hello.conf` is removed with `ensure = "absent"`. Leaving it out of the code would not
  remove it: Caravel only looks after what you declare.
- Two files ask for a reload. nginx is still reloaded only once, at the end.

## Step 5: Tie it together

Replace what is in `init.cvl`:

```lua,ignore
-- init.cvl
local common = require("data/common")

if facts.role == "web" then
  local web = require("roles/web")
  web(common.sites)
end
```

`require("data/common")` runs `data/common.cvl` and gives you what it returned. Leave off
the `.cvl`.

`facts.role` is not something Caravel knows by itself. You will tell it next.

## Step 6: Give the host its role

Facts of your own go in files in `/etc/caravel/facts.d` on each host:

```sh
mkdir -p /etc/caravel/facts.d
echo "role: web" > /etc/caravel/facts.d/role.yaml
caravel facts role
```

```text
web
```

If it says `no fact named "role"` instead, the warning above that line says why the file was
skipped. `chmod 644 /etc/caravel/facts.d/role.yaml` fixes the most common cause, a file that
other users can change.

The same project can now go on every machine. Those with the role `web` become web
servers, and others are left alone until you write a role for them.

## Step 7: Check and apply

First look for mistakes. This does not look at the system or change it:

```sh
caravel validate
```

```text
. is valid
```

Then preview, and apply:

```sh
caravel apply . --check --diff
caravel apply .
```

```text
changed: File /var/www/blog (created)
changed: File /var/www/blog/index.html (created)
changed: File /var/www/docs (created)
changed: File /var/www/docs/index.html (created)
changed: File /etc/nginx/conf.d/hello.conf (removed)
changed: File /etc/nginx/conf.d/sites.conf (created)
changed: Service nginx (reloaded)
10 resources: 3 unchanged, 7 changed
```

Look at `/etc/nginx/conf.d/sites.conf` to see what the template became, and try both sites:

```sh
curl http://localhost:8080/
curl http://localhost:8008/
```

## Step 8: Add a site

This is where the work pays off. Add one line to the list in `data/common.cvl`:

```lua,ignore
    { name = "shop", port = 8009, title = "Provisions" },
```

Preview with `caravel apply . --check --diff`, then apply. The directory, the page, the
settings and the reload all follow from that one line.

## Step 9: Keep it in Git

If you use Git, commit the whole directory. Anyone can then see what your machines should
look like, and who changed what. To use the project on another machine, install Caravel
there, clone the repository, set the role and run `caravel apply`.

## What you learned

- A project keeps data, templates and roles apart, joined by `require`.
- Templates build files from data. `vars` is what they can see.
- Facts, your own included, decide what each host gets.
- Removing something takes `ensure = "absent"`.
- `caravel validate` finds mistakes without touching the system.

Next, [Tutorial 3](tutorial-secrets.md) adds a password without writing it in plain text.
