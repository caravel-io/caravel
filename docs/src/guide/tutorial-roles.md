# Tutorial 6: A second role

Your web servers are twins: they have the same role, and so get the same code. In this tutorial you add a
machine that does something else, a **load balancer**. Visitors only see that one, and it passes each
request on to one of the web servers. If one of those is down, nobody notices.

You will see how roles share a profile, how one role can use what you know about another, and how a
change reaches only the servers that it is about.

It takes about 20 minutes, and carries on from [Tutorial 5](tutorial-servers.md), with the same
machines.

## Step 1: Write the profile

nginx can balance load too. It only needs other settings than on a web server. On `desk`, in `~/tortuga`, create `templates/balancer.conf.tmpl`:

```text
<%# templates/balancer.conf.tmpl %>
# Managed by Caravel. Changes made here will be overwritten.
<% for _, site in ipairs(sites) do %>
upstream <%= site.name %> {
<% for _, server in ipairs(servers) do %>
  server <%= server %>:<%= site.port %>;
<% end %>
}
server {
  listen <%= site.port %>;
  location / {
    proxy_pass http://<%= site.name %>;
  }
}
<% end %>
```

An `upstream` is a group of servers for nginx to choose from. Each site gets one, with all web servers in
it, and is reached on the same port as before.

Then create `manifests/profile/balancer.cvl`:

```lua,ignore
-- manifests/profile/balancer.cvl
local cvl = caravel.core

local servers = {}
for _, server in ipairs(require("data/servers")) do
  if server.role == "web" and not server.maintenance then
    table.insert(servers, server.name)
  end
end

cvl.Package{
  name = "nginx",
}

local conf = cvl.File{
  path     = "/etc/nginx/conf.d/balancer.conf",
  template = "templates/balancer.conf.tmpl",
  vars     = {
    sites = require("data/common").sites,
    servers = servers,
  },
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

The loop picks the names of the web servers from the list that you already keep. When you add a web server
there, the load balancer will find it by itself. You will use `maintenance` in step 4.

The package and the service are also in the `web` profile. That is fine, as a profile sets up its own thing completely, and no machine gets both.
If you find yourself writing the same resources in many profiles, make them a [module](tutorial-module.md), and use it in each.

The role, `manifests/role/lb.cvl`, is short, and one of its two profiles exists already:

```lua,ignore
-- manifests/role/lb.cvl
require("manifests/profile/base")
require("manifests/profile/balancer")
```

Check it and push it:

```sh
caravel lint
git add .
git commit -m "Add a load balancer"
git push
```

## Step 2: Add the server

You have set up two servers by hand, with the same commands each time. For the third one, put them in a script. On `desk`, create
`tools/join.sh`:

```bash
#!/bin/bash
# tools/join.sh
# Run this once on a new server, with its role: join.sh web
set -e
[ -f ~/.ssh/id_ed25519 ] || ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519

echo "Add this line to data/servers.cvl:"
echo "  { name = \"$(hostname)\", role = \"$1\", key = \"$(cat ~/.ssh/id_ed25519.pub)\" },"
read -p "Press Enter when this server may read the repository: "

git ls-remote git@desk:tortuga.git
caravel config set source.git git@desk:tortuga.git
caravel config set manifest "manifests/role/$1.cvl"
caravel agent once
caravel agent install
```

These are the commands from Tutorial 5. The two lines with `echo` write what you have to add to your list, so
that you can copy it, and `read` waits until you have done that. `$1` is the role that you give the script.

Now make the server, copy the script to it, and run it. On your computer:

```sh
docker run -d --name lb1 --hostname lb1 --network fleet --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker cp desk:/root/tortuga/tools/join.sh - | docker cp - lb1:/root/
docker exec -it lb1 bash /root/join.sh lb
```

The last word is `lb`, the new role. With a real server, that is `scp tools/join.sh root@lb1:` and `ssh -t root@lb1 bash join.sh lb`.

```text
Add this line to data/servers.cvl:
  { name = "lb1", role = "lb", key = "ssh-ed25519 AAAA... root@lb1" },
Press Enter when this server may read the repository:
```

Leave it waiting. On `desk`, add that line to `data/servers.cvl`. `caravel fmt` then writes it like the other entries, and any other code of
the project that is not in the usual style. Then let `lb1` in:

```sh
caravel fmt
git add .
git commit -m "Add lb1"
git push
caravel apply manifests/role/git.cvl
```

In your other window, press Enter, and answer `yes` when SSH asks about `desk`. Then `lb1` sets itself up:

```text
applying manifests/role/lb.cvl on lb1 (Debian 13, caravel 0.8.0)
changed: Package openssh-server (installed)
changed: Service ssh (started)
changed: AuthorizedKey root (created)
changed: Package nginx (installed)
changed: File /etc/nginx/conf.d/balancer.conf (created)
changed: Service nginx (started)
6 resources: 6 changed in 8.5 s
the agent is running, as caravel-agent.service
```

## Step 3: Try it

On `desk`, ask the load balancer for the same page twice:

```sh
curl http://lb1:8080/ http://lb1:8080/
```

```text
<h1>The ship's log</h1>
<p>Served by web1</p>
<h1>The ship's log</h1>
<p>Served by web2</p>
```

It may begin with `web2` for you, but you should see both.

Now stop nginx on `web2`, as if it had crashed, and ask again:

```sh
ssh web2 systemctl stop nginx
curl http://lb1:8080/ http://lb1:8080/
```

```text
<h1>The ship's log</h1>
<p>Served by web1</p>
<h1>The ship's log</h1>
<p>Served by web1</p>
```

Visitors notice nothing. The next run of the agent on `web2` puts it right, and you can have it do that now:

```sh
ssh web2 caravel agent once
```

```text
applying manifests/role/web.cvl on web2 (Debian 13, caravel 0.8.0)
changed: Service nginx (started)
```

## Step 4: A change for one role

Say that you want to work on `web2`, and send no visitors there meanwhile. In `data/servers.cvl`, add
`maintenance = true` to its entry:

```lua,ignore
  {
    name = "web2",
    role = "web",
    maintenance = true,
    key = "ssh-ed25519 AAAA... web2",
  },
```

You made up that word yourself in step 1. Data is ordinary code, so it can hold whatever your profiles
want to know. Commit, push, and have all servers do a run:

```sh
git commit -a -m "Take web2 out for maintenance"
git push
tools/all.sh caravel agent once
```

```text
== web1
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.8.0)
17 resources: 17 unchanged, 0 changed in 42 ms
== web2
applying manifests/role/web.cvl on web2 (Debian 13, caravel 0.8.0)
17 resources: 17 unchanged, 0 changed in 42 ms
== lb1
applying manifests/role/lb.cvl on lb1 (Debian 13, caravel 0.8.0)
changed: File /etc/nginx/conf.d/balancer.conf (content)
changed: Service nginx (reloaded)
6 resources: 4 unchanged, 2 changed in 1.2 s
```

All three fetched the new code, but only the load balancer had something to do. `web2` still runs, and
you can reach it from `desk`, but visitors do not get there any more.

When you are done, take the commit back. Git knows how to undo it:

```sh
git revert --no-edit HEAD
git push
tools/all.sh caravel agent once
```

`web2` is back in the group.

## Step 5: A change for all roles

The list of sites in `data/common.cvl` is used by the web servers and by the load balancer. Add one more
site to it:

```lua,ignore
    {
      name = "harbor",
      port = 8011,
      title = "Where we moored",
    },
```

```sh
git commit -a -m "Add a site about harbors"
git push
tools/all.sh caravel agent once
curl http://lb1:8011/
```

The web servers get the page, the load balancer learns to pass it on, and all from that one entry. For a
moment one server is ahead of the others, as each fetches the code at its own time. Here that does no
harm. Where it would, push in two steps: first what the web servers need, then what the load balancer does
with it.

## What you learned

- A new kind of server is a new role. It lists the profiles that the server gets, and can use those that are there.
- Profiles can share data. The list of servers is also the list for the load balancer.
- Every server fetches every commit, but changes only what is different for its own role.
- Servers do not change at the same moment.

Keep the machines. After a restart of your computer, `docker start desk web1 web2 lb1` brings them back.
`lb1` comes last, as nginx there looks up the names of the web servers when it starts.

Next, [Tutorial 7](tutorial-shared-secrets.md) gives these servers their secrets.
