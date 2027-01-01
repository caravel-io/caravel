# Tutorial 5: Several servers

So far everything was on one machine: your code, your key and the web server. In this tutorial, each of them gets a machine of its
own. Your code goes in a git repository on a server, two web servers follow it, and you work from
a computer of your own. A change is then a commit, and reaches both.

This is the longest part of the guide, and has the most new things in it. You can stop after any step and go on later.

It takes about an hour, and uses the project from [Tutorial 2](tutorial-project.md) and the agent
from [Tutorial 4](tutorial-agent.md).

## The machines

You need Docker, and the `caravel-try` image from
[In a container for practice](installation.md#in-a-container-for-practice). If you used that for the
other tutorials, you have it already. You will make three machines, each in a container:

| Machine | What it is | In real life |
|---|---|---|
| `desk` | where you work, and the git server | your own computer, and GitHub, GitLab or a git server of your own |
| `web1`, `web2` | web servers that serve the same sites | servers, in the cloud or not |

This is how they will work together:

1. You change the code on `desk`, commit it and push it to the git server.
2. The agent on each web server looks at the git server every 30 minutes, and gets the newest commit.
3. It applies that, and the server is as the code says.

So you do not log in to a web server to change it. Each one gets the code by itself, as the machine in Tutorial 4 did.

There are two kinds of SSH keys in this, and it helps to keep them apart:

| Key | Where it is | What it is for |
|---|---|---|
| yours | on `desk` | pushing code, and logging in to the servers to look around |
| that of a server | on that server | reading the code, and nothing else |

Open two terminal windows. One is for your own computer, where you run Docker, and later for the new servers. The other will be a shell on
`desk`, where you do nearly everything. Each step says where you are. On Windows, use a WSL terminal, as some commands here need `bash`.

## Step 1: Make your desk

On your computer, make a network, on which the machines can find each other by name, and the first
machine:

```sh
docker network create fleet
docker run -d --name desk --hostname desk --network fleet --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
```

Now move your project there. If it is in the container `web1`, still on your computer, run:

```sh
docker cp web1:/root/tutorial/tortuga - | docker cp - desk:/root/
docker cp web1:/root/.config - | docker cp - desk:/root/
docker rm -f web1
```

- The first line copies the project, with its history in git.
- The second copies your private key from Tutorial 3. It must not stay on a web server: whoever breaks
  in there could then read every secret. If you skipped that tutorial, there is no such key, and the
  line fails. That does no harm.
- The last line deletes `web1`. You do not need to save anything else, as the code says how to make it
  again.

> **No project any more?** Open the shell below first. In it, follow steps 1 to 6 and 9 of
> [Tutorial 2](tutorial-project.md), but leave out the line `cd ~/tutorial`. There is nothing to apply.
> Later on, Caravel will count fewer resources for you than shown here.

In your other window, open a shell on `desk`, and go to the project:

```sh
docker exec -it desk bash -c 'umask 022; cd; exec bash'
```

```sh
cd ~/tortuga
ls
```

You should see `Caravel.toml`, `data`, `manifests` and `templates`, among others.

## Step 2: Tidy up the web role

Until now, the project was for one machine that you kept changing. Two things in it do not fit new servers:

- In `manifests/profile/web.cvl`, delete the part that begins with `-- Left over from Tutorial 1`,
  up to and including its closing `}`. No machine has that file any more. Near the end of the file, change the last line of
  the service to `reload_if = { conf.changed },`.
- The app from Tutorial 3 wants a password from a data file named after the host. `web2` has no such file, so the app stays out for now. [Tutorial 7](tutorial-shared-secrets.md) brings it back, with a
  password that both servers can read.

Every server will also get a new profile, `base`, for what all of them need. So make
`manifests/role/web.cvl` look like this:

```lua,ignore
-- manifests/role/web.cvl
require("manifests/profile/base")
require("manifests/profile/web")
require("manifests/profile/backups")
```

## Step 3: Let the admins in

This step writes the profile `base`. It sets up SSH on every server, and lets you log in from your desk. First you need an SSH key of your
own. Make one, and show the public half:

```sh
ssh-keygen -q -t ed25519 -N "" -C blackbeard -f ~/.ssh/id_ed25519
cat ~/.ssh/id_ed25519.pub
```

`-N ""` means that the key has no passphrase, which is fine to practice. If you have a key for real use,
it should have one.

This is not the key from Tutorial 3. That one opens secrets, and this one lets you log in to servers.

Create `data/admins.cvl`, with the line that you just saw between the quotes:

```lua
-- data/admins.cvl
-- SSH keys of the people who look after the servers.
return {
  "ssh-ed25519 AAAA... blackbeard",
}
```

Then the profile that uses it, `manifests/profile/base.cvl`:

```lua,ignore
-- manifests/profile/base.cvl
local cvl = caravel.core

cvl.Package{
  name = "openssh-server",
}

cvl.Service{
  name   = "ssh",
  ensure = "running",
  enable = true,
}

cvl.AuthorizedKey{
  user  = "root",
  key   = require("data/admins"),
  exact = true,
}
```

It installs SSH, starts it, and lets everyone in `data/admins.cvl` log in as root.

`exact = true` removes every other key, also one that your cloud provider may have put there. When a
colleague leaves, you delete an entry from the list, and no server lets them in any more.

Many teams do not log in as root, but as themselves, and then use `sudo`. That works in the same way, with a
[`User`](../reference/user.md) and an `AuthorizedKey` for each person.

(The service is called `ssh` on Debian and Ubuntu, and `sshd` on Rocky, Alma and RHEL.)

## Step 4: Set up the git server

The servers need a repository that they can all reach. In real life, that is probably on GitHub, GitLab or a git server that you
already have. So that you need no account of your own for this tutorial, `desk` plays that part, with a small git server that Caravel sets up.

You do not have to understand everything in this step. It only stands in for the real thing, and with a git
server of your own, you do not need this profile at all. One idea is worth keeping: each server gets a **deploy key**, which is a key that may only read this one
repository. GitHub and GitLab have those too.

First, `data/servers.cvl`. It is empty now, and each server gets an entry later:

```lua
-- data/servers.cvl
return {}
```

Then `manifests/profile/git-server.cvl`:

```lua,ignore
-- manifests/profile/git-server.cvl
local cvl = caravel.core
local repository = "/srv/git/tortuga.git"

cvl.User{
  name  = "git",
  home  = "/srv/git",
  shell = "/usr/bin/git-shell",
}

cvl.Exec{
  name    = "create tortuga.git",
  command = `git init --bare -b main {repository}`,
  creates = repository,
  user    = "git",
}

-- Admins may push. A server may only read this one repository.
local keys = {}
for _, key in ipairs(require("data/admins")) do
  table.insert(keys, key)
end
for _, server in ipairs(require("data/servers")) do
  table.insert(keys, `restrict,command="git-upload-pack '{repository}'" {server.key}`)
end

cvl.AuthorizedKey{
  user  = "git",
  key   = keys,
  exact = true,
}
```

If you are curious, this is what the profile does:

- The user `git` owns the repository. Its shell, `git-shell`, only allows git commands.
- `git init` runs only if the repository is not there yet, because of `creates`.
- `restrict,command="..."` is an option of SSH. Whoever logs in with that key gets this one command,
  which reads the repository, and nothing else.

Last, the role, `manifests/role/git.cvl`:

```lua,ignore
-- manifests/role/git.cvl
require("manifests/profile/base")
require("manifests/profile/git-server")
```

Apply it, here on `desk`:

```sh
caravel apply manifests/role/git.cvl
```

```text
applying manifests/role/git.cvl on desk (Debian 13, caravel 0.9.0)
changed: Package openssh-server (installed)
changed: Service ssh (started)
changed: AuthorizedKey root (created)
changed: User git (created)
changed: Exec create tortuga.git
changed: AuthorizedKey git (created)
6 resources: 6 changed in 4.9 s
```

## Step 5: Push your code

Check the code, and put everything in the repository:

```sh
caravel lint
echo "StrictHostKeyChecking accept-new" >> ~/.ssh/config
git add .
git commit -m "Set up servers from one repository"
git remote add origin git@desk:tortuga.git
git push -u origin main
```

```text
no mistakes found in .
```

The second command is a setting for SSH on `desk`. It trusts a machine the first time it sees it, so that you are not asked about each
of them. The output of `git push` therefore has the line `Warning: Permanently added 'desk'`, which is normal. If that machine has another key later, SSH still refuses. On a network that you do not trust, leave this out, and compare
the key that SSH shows with the real one.

## Step 6: Add the first server

A new server needs two things: a key, to read the repository with, and an agent that knows its role. On your computer, make a new
`web1`, and open a shell on it:

```sh
docker run -d --name web1 --hostname web1 --network fleet --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker exec -it web1 bash -c 'umask 022; cd; exec bash'
```

With a real server, that is `ssh root@web1`. Make the key, and show its public half:

```sh
ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519
cat ~/.ssh/id_ed25519.pub
```

```text
ssh-ed25519 AAAA... root@web1
```

On `desk`, open `data/servers.cvl`, and add the server, with that key:

```lua
-- data/servers.cvl
return {
  {
    name = "web1",
    role = "web",
    key = "ssh-ed25519 AAAA... root@web1",
  },
}
```

Commit it, and then have the git server let `web1` in:

```sh
git commit -a -m "Add web1"
git push
caravel apply manifests/role/git.cvl
```

```text
applying manifests/role/git.cvl on desk (Debian 13, caravel 0.9.0)
changed: AuthorizedKey git (1 added)
6 resources: 5 unchanged, 1 changed in 24 ms
```

On `web1`, see if it may read the repository. SSH asks whether you trust `desk`: answer `yes`.
On real servers, first compare the fingerprint that SSH shows with the one that `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub` prints on the git server, because this server will run the code from there as root.

```sh
git ls-remote git@desk:tortuga.git
```

The rest you know from [Tutorial 4](tutorial-agent.md): say where the code is and which manifest to apply, do a first run, and start
the agent.

```sh
caravel config set source.git git@desk:tortuga.git
caravel config set manifest manifests/role/web.cvl
caravel agent once
caravel agent install
```

`web1` fetches the code, and becomes a web server:

```text
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Package openssh-server (installed)
changed: Service ssh (started)
changed: AuthorizedKey root (created)
changed: Package nginx (installed)
changed: File /var/www/blog (created)
changed: File /var/www/blog/index.html (created)
...
changed: File /etc/nginx/conf.d/sites.conf (created)
changed: Service nginx (started)
changed: User backups (created)
changed: AuthorizedKey backups: backup-server (created)
15 resources: 1 unchanged, 14 changed in 8.3 s
the agent is running, as caravel-agent.service
```

From now on, `web1` applies whatever is pushed to `main`. Whoever can push to the repository is therefore root on every server, so it needs the same protection as root itself.

On `desk`, see if it works:

```sh
curl http://web1:8080/
ssh web1 caravel agent status
```

```text
<h1>The ship's log</h1>
<p>Served by web1</p>
running since 09:12 UTC, version 0.9.0
manifest: manifests/role/web.cvl
source: git@desk:tortuga.git, main (3f1c2ab)
last run: 09:12 UTC, 0 changed, 15 unchanged
next run: 09:42 UTC, then 30 min after each run
```

The last run changed nothing: that is the agent's own first run, right after yours.

To add a server, you always do these steps: it makes a key, you put the key in the list, and the agent does the rest.

You will not need the shell on `web1` again, so you can leave it with `exit`. Everything else comes from the code. The role also put
your SSH key there, so from `desk` you can look around whenever you like.

## Step 7: Add the second server

The same again, now for `web2`. On your computer:

```sh
docker run -d --name web2 --hostname web2 --network fleet --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker exec -it web2 bash -c 'umask 022; cd; exec bash'
```

Then, in that shell:

```sh
ssh-keygen -q -t ed25519 -N "" -f ~/.ssh/id_ed25519
cat ~/.ssh/id_ed25519.pub
```

On `desk`, add its entry to `data/servers.cvl`, below that of `web1`, with the name `web2` and the new key. Then:

```sh
git commit -a -m "Add web2"
git push
caravel apply manifests/role/git.cvl
```

On `web2`, answer `yes` again:

```sh
git ls-remote git@desk:tortuga.git
caravel config set source.git git@desk:tortuga.git
caravel config set manifest manifests/role/web.cvl
caravel agent once
caravel agent install
```

On `desk`, try it:

```sh
curl http://web2:8080/
```

```text
<h1>The ship's log</h1>
<p>Served by web2</p>
```

You only gave `web2` a name, a role and a key. Everything else came from the code, so if a server breaks, you can delete it and make it again in the same way. For the third server, in [Tutorial 6](tutorial-roles.md), you put these commands in a script.

## Step 8: Change both

Now one change goes to both servers. On `desk`, add a site to the list in `data/common.cvl`, below the
others:

```lua,ignore
    {
      name = "crew",
      port = 8010,
      title = "Who is on board",
    },
```

Check it, commit and push:

```sh
caravel lint
git commit -a -m "Add a site for the crew"
git push
```

By themselves, the agents look for new code every 30 minutes. While you practice you do not want to wait, so have each of them do a run now:

```sh
ssh web1 caravel agent once
ssh web2 caravel agent once
```

```text
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /var/www/crew (created)
changed: File /var/www/crew/index.html (created)
changed: File /etc/nginx/conf.d/sites.conf (content)
changed: Service nginx (reloaded)
17 resources: 13 unchanged, 4 changed in 1.1 s
applying manifests/role/web.cvl on web2 (Debian 13, caravel 0.9.0)
changed: File /var/www/crew (created)
changed: File /var/www/crew/index.html (created)
changed: File /etc/nginx/conf.d/sites.conf (content)
changed: Service nginx (reloaded)
17 resources: 13 unchanged, 4 changed in 1.1 s
```

If an agent happened to be faster than you, its server has nothing left to change.

That is how you work from now on: change the code, check it, commit it and push it.

## Step 9: Ask all servers with one command

You will often want to run the same command on every server, as you just did. A small script saves the typing. On `desk`, make a folder
for it:

```sh
mkdir tools
```

Create `tools/all.sh`:

```bash
#!/bin/bash
# tools/all.sh
# Run a command on every server, one after the other: tools/all.sh uptime
cd "$(dirname "$0")/.."
for server in $(sed -n 's/.*name = "\([^"]*\)".*/\1/p' data/servers.cvl); do
  echo "== $server"
  ssh "$server" "$@"
done
```

The part with `sed` looks worse than it is: it finds the names in `data/servers.cvl`, so that you need not change the script for a new
server.

Try it, and commit it:

```sh
chmod +x tools/all.sh
tools/all.sh caravel agent once
git add .
git commit -m "Add a script to run a command on every server"
git push
```

```text
== web1
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
17 resources: 17 unchanged, 0 changed in 42 ms
== web2
applying manifests/role/web.cvl on web2 (Debian 13, caravel 0.9.0)
17 resources: 17 unchanged, 0 changed in 42 ms
```

## Topics covered

- A `base` profile for what every server needs
- Setting up a git server, with a key for each server that can only read
- Adding a server
- Changing several servers with one push
- Running a command on all of them

Keep the machines. If you stop them, or restart your computer, `docker start desk web1 web2` brings them
back. Next, [Tutorial 6](tutorial-roles.md) puts a load balancer in front of the web servers.
