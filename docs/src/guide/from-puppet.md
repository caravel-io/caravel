# Coming from Puppet

This page begins with what works differently in Caravel, and what you write in place of some common Puppet code. After that come the features of Puppet that Caravel does not have, each with a way to get
a similar result. The names of commands and features are in [a table of their own](other-tools.md#names-in-puppet-ansible-and-caravel).

## What is different

- **There is no catalog.** The code runs on the host, and each resource is applied when the code reaches
  it. The order in the file is the order of the run, so there is no `require` or `before` between
  resources.
- **Nothing is ordered for you.** Puppet makes a folder before the files in it, also if you declare them the other way round. In Caravel, the folder has to come first in the
  code, or the run stops.
- **The first failure stops the run.** Puppet skips what depends on the failed resource and does the
  rest. To go on after a failure, see [below](#go-on-after-a-failure).
- **The agent needs no server.** It applies a file on the host, or gets the code from git itself.
- **The same thing can be declared twice.** In Puppet, a second declaration of one file is an error. In Caravel, each declaration is applied when its turn comes. If two of them
  differ, every run makes both changes, one after the other, and there is no warning. You see it in the output, where the file is `changed` in every run.
- **A class with parameters becomes a [module](modules.md).** A class without any is a [profile](roles.md), which is a file that you `require`. As with `include`, it runs once, however often it is
  required.

## Puppet code and its equivalents

| Puppet | Caravel |
|---|---|
| `if $facts['os']['family'] == 'Debian'` | `if facts.os.family == "debian" then`, with the name in lowercase |
| `$users.each \|$user\| { ... }` | `for _, user in ipairs(users) do ... end` |
| `fail('message')` | `error("message")` |
| `ensure => latest` | `ensure = "latest"` |
| `validate_cmd` of a `file` | `validate` of a [`File`](../reference/file.md) |
| `recurse => true` with `source`, and `purge => true` | `ensure = "directory"` with `source`, and `purge = true`. Both are for the whole tree, so there is no `recurse` |
| `purge_ssh_keys` of a `user` | `exact = true` of an [`AuthorizedKey`](../reference/authorizedkey.md), with all keys in that one declaration |
| `try_sleep` of an `exec` | `delay` of an [`Exec`](../reference/exec.md) |
| `tidy` | [`Tidy`](../reference/extras/tidy.md) of the extras |
| `file_line` | [`FileLine`](../reference/fileline.md) |
| `puppet resource user blackbeard` | `User.get{ name = "blackbeard" }` in code: see [Handles](handles.md#read-something-without-managing-it) |
| `puppet agent --test` | [`caravel agent once`](agent.md) |
| `puppet agent --disable 'reason'` | `caravel agent pause "reason"`. The agent goes on checking, and changes nothing |
| `puppet parser validate` | [`caravel lint`](linting.md), which also runs the code |

## Hiera

Puppet looks up the parameters of a class in Hiera by their names, and `hiera.yaml` has the order of the files. Caravel looks nothing up by itself. A profile loads its data, and the order of the layers is
code:

```lua,ignore
local data = caravel.merge(
  require("data/common"),
  require("data/system/" .. facts.os.family),
  require("data/" .. facts.network.hostname)
)
```

The last one wins. The [Data](data.md) guide has the whole example, under [Data in layers](data.md#data-in-layers), and explains how a data file can hold
[all parameters of a module](data.md#data-for-a-module).

## Exported resources

With exported resources, a host declares something that another host collects, such as a check for the monitoring server. In Caravel, a host does not know what other hosts declared. But each host has the
whole project, so what the hosts need to know about each other can be a list in `data`:

```lua,ignore
-- data/servers.cvl
return {
  {
    name = "web1",
    address = "10.0.0.11",
  },
  {
    name = "web2",
    address = "10.0.0.12",
  },
}
```

The profile of the monitoring server goes through the list:

```lua,ignore
for _, server in ipairs(require("data/servers")) do
  caravel.core.File{
    path    = `/etc/nagios/conf.d/{server.name}.cfg`,
    content = `define host \{\n  host_name {server.name}\n  address {server.address}\n}\n`,
  }
end
```

The list does not fill itself: for a new server, you add an entry. [Tutorial 6](tutorial-roles.md) does the same for a load balancer.

## Virtual resources

A virtual resource is declared in one place, and only managed on the hosts that realize it. Accounts are a common case. Here, that is a function in a file of its own:

```lua,ignore
-- lib/accounts.cvl
local people = {
  mary = {
    name = "mary",
    uid = 1601,
  },
  francis = {
    name = "francis",
    uid = 1602,
  },
}

return function(name)
  caravel.core.User(people[name])
end
```

A profile calls it for the people that it needs:

```lua,ignore
local account = require("lib/accounts")

account("mary")
```

If two profiles call it for the same person, that is no error, and the second call has nothing to do. See [Splitting code with `require`](projects.md#splitting-code-with-require).

## Concat

The `concat` module builds one file from parts that several classes declare. If one profile knows all the parts, use a [template](templates.md) for the whole file. If several profiles
add something, and the program reads a folder such as `conf.d`, each profile can have a file of its own there:

```lua
caravel.core.File{
  path    = "/etc/rsyslog.d/50-shop.conf",
  content = "local3.* /var/log/shop.log\n",
}
```

Without such a folder, each profile can look after a few lines of the file with [`FileBlock`](../reference/extras/fileblock.md) of the extras.

## Augeas

`augeas` changes single settings in many formats, by the structure of the file. Caravel has resources for the formats that come up most. In the extras, [`IniSetting`](../reference/extras/inisetting.md) is for INI files
and [`JsonSetting`](../reference/extras/jsonsetting.md) for JSON. For a line in any other file, there is [`FileLine`](../reference/fileline.md):

```lua
caravel.core.FileLine{
  path  = "/etc/login.defs",
  line  = "UMASK 027",
  match = "^UMASK",
}
```

There is no good way to change a setting deep inside another format, such as XML. In that case, manage the whole file with a [template](templates.md).

## Noop for a single resource

With `noop => true`, a single resource only reports what it would change, while the rest of the run changes things. There is no good way to do this in Caravel, as `--check` is for a whole run. You can
check one profile by itself:

```sh
sudo caravel apply manifests/profile/ntp.cvl --check --diff
```

## Tags

`puppet agent --tags ntp` applies only what has that tag. In Caravel, you name the manifest with the part that you want. A profile is a manifest too, and does not need the others:

```sh
sudo caravel apply manifests/profile/ntp.cvl
```

## Run stages

Run stages have some classes applied before all others, such as those for package repositories. In Caravel, the order in the [role](roles.md) is enough:

```lua,ignore
-- manifests/role/web.cvl
require("manifests/profile/repositories")
require("manifests/profile/base")
require("manifests/profile/web")
```

## Schedule

The metaparameter `schedule` limits a resource to certain hours. In Caravel, that is an `if`:

```lua
local hour = os.date("*t").hour

if hour >= 2 and hour < 4 then
  caravel.core.Package{
    name   = "openssl",
    ensure = "latest",
  }
end
```

It is the time of the host. The [agent](agent.md) has to run at least once in these hours, which it does with its usual interval of 30 minutes.

## Go on after a failure

Puppet goes on with everything that does not depend on the failed resource. In Caravel, you say which part may fail, with `caravel.try` and `go_on`:

```lua
caravel.try{
  run        = function()
    caravel.core.Package{
      name = "htop",
    }
  end,
  on_failure = function(failure)
    print("without htop: " .. failure.message)
  end,
  go_on      = true,
}
```

See [Handling failures](failures.md#continue-after-a-failure-with-go_on).

## Purging all resources of a type

`resources { 'user': purge => true }` removes every account that no code mentions. Caravel has no way to purge a whole type, such as all users or all packages. To remove an account, you declare it:

```lua
caravel.core.User{
  name   = "calico",
  ensure = "absent",
}
```

Inside of what you declare, Caravel can remove the rest:

- With `purge = true`, a [folder](resources.md#files) that is copied from `source` loses every file and folder that is not in `source`.
- With `exact = true`, an [`AuthorizedKey`](../reference/authorizedkey.md) removes all other keys of the user.
- With `exact_groups = true`, a [`User`](../reference/user.md) is taken out of all groups that are not in `groups`.

Puppet is a trademark of Perforce, and Ansible is a trademark of Red Hat. Caravel is not affiliated with or endorsed by either.
