# Roles and profiles

A way to organize a [project](projects.md) for many hosts, so that you can see what a host is for
at a glance. If you know Puppet, you know this pattern.
[Tutorial 2](tutorial-project.md) and [Tutorial 6](tutorial-roles.md) build it step by step.

- A **profile** sets up one thing completely, such as a web server or the account for backups. All resources are here.
- A **role** is what a host is for, such as a web server. Ideally, it is simply a list of profiles, and the only place where they are put together.
- Each host has **one** role.

```text
my-config/
  Caravel.toml
  manifests/role/web.cvl        a list of profiles
  manifests/role/db.cvl
  manifests/profile/base.cvl    resources
  manifests/profile/web.cvl
  manifests/profile/backups.cvl
  data/web.cvl                  values for the web server
```

Caravel does not need these names, nor check that you follow the pattern. The folders are a
convention, which we recommend. [Other layouts](projects.md#other-layouts) work too.

## A role

```lua,ignore
-- manifests/role/web.cvl
require("manifests/profile/base")
require("manifests/profile/web")
require("manifests/profile/backups")
```

Profiles run in this order. By convention, a role has no other code: no resources, values or `if`. When two
hosts need different things, give them different roles. Caravel does not enforce this, so you can break the convention if you need to.

## A profile

```lua,ignore
-- manifests/profile/web.cvl
local cvl = caravel.core
local data = require("data/web")

cvl.Package{
  name = "nginx",
}

local conf = cvl.File{
  path    = "/etc/nginx/conf.d/blog.conf",
  content = `server \{ listen {data.port}; root /var/www/blog; }\n`,
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

- **A profile does not require another profile.** If it did, the role would no longer show what a host gets. What always belongs
  together, such as a package, its files and its service, goes in one profile.
- **What comes first is up to the role.** If all profiles count on something, such as a mounted disk, put it in a profile that the role lists first.
- **What several profiles need goes in a [module](modules.md)**, such as a virtual host that both the blog and the shop have. Modules take parameters,
  so each profile can use it in its own way.
- **A profile gets its own values**, with `require("data/...")`. The role does not pass any. A file in `data/` only holds
  values: declaring a resource there is an error.
- **What its declarations have in common**, such as the owner of all files, can be set once, with
  [`with`](resources.md#defaults). In Puppet, defaults also reach the code that is called from there. Here they
  only count for what is declared with the new name.

## Values

```lua,ignore
-- data/web.cvl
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
