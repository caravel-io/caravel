# Roles and profiles

A way to organize a [project](projects.md) for many hosts, so that you can see what a host is for
at a glance. If you know Puppet, you know this pattern.
[Tutorial 2](tutorial-project.md) and [Tutorial 6](tutorial-roles.md) build it step by step.

- A **profile** sets up one thing, such as nginx, backups or your blog. All resources are here.
- A **role** is what a host is for, such as a web server. It is only a list of profiles.
- Each host has **one** role.

```text
my-config/
  Caravel.toml
  manifests/role/web.cvl        a list of profiles
  manifests/role/db.cvl
  manifests/profile/base.cvl    resources
  manifests/profile/nginx.cvl
  manifests/profile/blog.cvl
  data/blog.cvl                 values for the blog
```

Caravel does not need these names, nor check that you follow the pattern. The folders are a
convention, which we recommend. [Other layouts](projects.md#other-layouts) work too.

## A role

```lua,ignore
-- manifests/role/web.cvl
require("manifests/profile/base")
require("manifests/profile/nginx")
require("manifests/profile/blog")
```

Profiles run in this order. There is nothing else in a role: no resources, values or `if`. When two
hosts need different things, give them different roles.

## A profile

```lua,ignore
-- manifests/profile/nginx.cvl
caravel.core.Package{ name = "nginx" }

local nginx = caravel.core.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
}

return { nginx = nginx }
```

What a file returns is what `require` gives to others. Here that is the service, so that another
profile can reload it with [`on_change`](reacting.md#on_change):

```lua,ignore
-- manifests/profile/blog.cvl
local web = require("manifests/profile/nginx")
local data = require("data/blog")

caravel.core.File{
  path = "/etc/nginx/conf.d/blog.conf",
  content = `server \{ listen {data.port}; }\n`,
  on_change = web.nginx.reload,
}
```

- **A profile requires what it needs.** The blog needs nginx, so it says so. A file runs only the
  first time it is required, so it does not matter that the role lists nginx too.
- **A profile gets its own values**, with `require("data/...")`. The role does not pass any.
- **What its declarations have in common**, such as the owner of all files, can be set once, with
  [`with`](resources.md#defaults). In Puppet, defaults also reach the code that is called from there. Here they
  only count for what is declared with the new name.

## Values

```lua,ignore
-- data/blog.cvl
local port = 80
if facts.network.hostname == "web-test" then
  port = 8080
end

return { port = port }
```

Data is ordinary code, so it can depend on [facts](facts.md). Secrets of one host go in a file named
after it: see [Data and secrets](secrets.md).

## Applying a role

A role is a manifest like any other. On each host, apply the one that it needs:

```sh
sudo caravel apply manifests/role/web.cvl
```

Paths in it still start at the folder with `Caravel.toml`, so nothing else is needed. In particular, you
need no `init.cvl`.

## Checking every role

```sh
caravel validate manifests/role/*.cvl
```

This runs all of them without changing anything, on any computer. If you use
[`caravel init --ci`](projects.md#checking-every-change), put this command in the workflow, as a plain
`caravel validate` does not know which files are manifests.

If the code of a role needs the [facts of its hosts](projects.md#checking-for-another-host), check
each role with those of its own:

```sh
caravel validate manifests/role/web.cvl --facts facts/web1.json --facts facts/web2.json
caravel validate manifests/role/db.cvl --facts facts/db1.json
```

## Letting the host choose

If you would rather run the same command on every host, write the role in a file on each of them. It
becomes a [fact](facts.md#custom-facts):

```sh
sudo mkdir -p /etc/caravel/facts.d
echo "role: web" | sudo tee /etc/caravel/facts.d/role.yaml
```

Then an `init.cvl` can pick the role, and `sudo caravel apply .` is enough:

```lua,ignore
-- init.cvl
local role = facts.role or error("this host has no role: set one in /etc/caravel/facts.d")
require("manifests/role/" .. role)
```

A host without a role fails, which is better than quietly doing nothing.

## When to write a module instead

A profile runs once and takes no parameters. If you need something several times, such as a virtual
host for each site, or want to share it between projects, write a [module](modules.md) and use it in
your profiles.
