# Roles and profiles

A way to organize a [project](projects.md) for many hosts, so that you can see what a host is for
at a glance. If you know Puppet, you know this pattern.
[Tutorial 2](tutorial-project.md) and [Tutorial 6](tutorial-roles.md) build it step by step.

| | What it does | Uses data? |
|---|---|---|
| **Role** | What a host is for, such as a web server: a list of profiles | No |
| **Profile** | One thing that your hosts need, such as the blog or the backups: resources, and modules with their values | Yes, and only here |
| **[Module](modules.md)** | How to set up a piece of software, with parameters and defaults | No, it gets parameters |
| **[Data](data.md)** | The values, for all hosts or for one | |

Each host has **one** role.

```text
my-config/
  Caravel.toml
  manifests/role/web.cvl        a list of profiles
  manifests/role/db.cvl
  manifests/profile/base.cvl    resources
  manifests/profile/web.cvl
  manifests/profile/backups.cvl
  modules/grog/Server.cvl       a resource of your own, caravel.grog.Server
  data/web.cvl                  values for the web server
```

Caravel does not need these names, nor check that you follow the pattern. The folders are a
convention, which we recommend. [Other project layouts](projects.md#other-project-layouts) work too.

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
- **What has settings goes in a [module](modules.md)**, and so does what several profiles need. See [Profiles and modules compared](#profiles-and-modules-compared)
- **A profile gets its own values**, with `require("data/...")`, and passes them on to modules. The role does not pass any. A file in `data/` only holds
  values: declaring a resource there is an error.
- **What its declarations have in common**, such as the owner of all files, can be set once, with
  [`with`](resources.md#defaults). In Puppet, defaults also reach the code that is called from there. Here they
  only count for what is declared with the new name.

## Data of a profile

```lua,ignore
-- data/web.cvl
local port = 80
if facts.network.hostname == "web-test" then
  port = 8080
end

return {
  port = port,
}
```

Data is ordinary code, so it can depend on [facts](facts.md). Secrets of one host go in a file named
after it: see [Secrets](secrets.md).

## Apply a role

A role is a manifest like any other. On each host, apply the one that it needs:

```sh
sudo caravel apply manifests/role/web.cvl
```

Paths in it still start at the folder with `Caravel.toml`, so nothing else is needed. In particular, you
need no `init.cvl`.

## Check all roles

```sh
caravel lint
```

This runs all roles and profiles without changing anything, on any computer. The workflow of
[`caravel init --ci`](projects.md#check-code-in-git-and-ci) does the same.

To find out whether each role also works on the hosts that have it, Caravel needs the [facts of these hosts](projects.md#validate). With a
[server](../server/validate.md), that is one command:

```sh
caravel validate
```

## Choose the role with a fact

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

## Profiles and modules compared

Ask what the values are for:

- **The code needs a value**, such as a password or the address of a server: look it up in the profile.
- **Somebody should be able to change settings**, such as a port, a log level and a number of workers, which all have a default: write a
  [module](modules.md), also if only one profile uses it.

If a profile looks up more than a few values, it is time for a module. Its parameters are then the list of what can be set, with types and
comments. Nobody has to read the code to find out, your editor shows them, and a misspelled one is an error.

A module can be a folder in your project. This makes one, with an example to change:

```sh
caravel module new-resource grog.Server
```

The profile then puts the module and the data together:

```lua,ignore
-- manifests/profile/grog.cvl
local host = require("data/" .. facts.network.hostname)

caravel.grog.Server{
  version  = "2.1",
  port     = host.grog_port,
  password = host.grog_password,
}
```

What a host does not set is `nil`, and the module uses its default. The [Data](data.md) guide has more, under [Data for a module](data.md#data-for-a-module), also for software with
very many settings.

A module never reads the data of your project. It gets everything as parameters, so it also works in another project, and everybody can see what it uses.
