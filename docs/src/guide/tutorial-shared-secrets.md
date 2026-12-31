# Tutorial 7: Secrets for several servers

In [Tutorial 3](tutorial-secrets.md) you encrypted a password for one host. With several servers, there
are more questions. Which servers can read a password? How does a colleague get access? And what do you
do when somebody breaks in?

It takes about 40 minutes, and carries on from [Tutorial 6](tutorial-roles.md), with the same machines.
Do everything on `desk`, in `~/tortuga`, unless it says otherwise.

## Step 1: A key for every server

You need your own key first. If you did Tutorial 3, you have it, and this only says so:

```sh
caravel secrets key create
```

If you skipped that tutorial, add your key and apply it, as in [its first step](tutorial-secrets.md#step-1-your-own-key).

Then have each server make a key:

```sh
tools/all.sh caravel secrets key create --host
```

```text
== web1
age1...
private key: /etc/caravel/key.txt (keep it safe)
== web2
age1...
private key: /etc/caravel/key.txt (keep it safe)
== lb1
age1...
private key: /etc/caravel/key.txt (keep it safe)
```

The long lines are the public keys. The private ones stay where they are. The public ones go in `Caravel.toml`. You need not copy them, as
`-` takes the key from what another command prints:

```sh
ssh web2 caravel secrets key show --host | caravel secrets host add web2 -
ssh lb1 caravel secrets key show --host | caravel secrets host add lb1 -
```

```text
added web2 to [secrets.hosts] in Caravel.toml
Not applied yet: `caravel secrets rekey` does that
...
```

`web1` is there already if you did Tutorial 3, with the key of the machine that you deleted. Caravel does not
replace a key unless you say so. If you skipped that tutorial, leave out `--replace`:

```sh
ssh web1 caravel secrets key show --host | caravel secrets host add web1 - --replace
```

```text
replaced the key of web1 in [secrets.hosts] in Caravel.toml
Not applied yet: `caravel secrets rekey` does that
```

Now apply all of it at once:

```sh
caravel secrets rekey
```

```text
lb1 is new in [secrets.hosts]: age1...
web1 is new in [secrets.hosts]: age1...
web2 is new in [secrets.hosts]: age1...
the old key of web1 is taken out
data/web1.cvl                  + web1 (new key)  (already: anne)
...
Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

It also warns that whoever has the old key can still open old versions of `data/web1.cvl`. Here nobody has it, as it
is gone with the machine.

The next new server should make its key by itself. In `tools/join.sh`, add this above the line that
begins with `read`:

```bash
echo "Then run these in the project, for its secrets:"
echo "  caravel secrets host add $(hostname) $(caravel secrets key create --host 2> /dev/null)"
echo "  caravel secrets rekey"
```

## Step 2: A secret for a group

Both web servers run the app from Tutorial 3, with the same password. A file named after one host will not
do. There is `data/common.cvl`, which every host can read, but `lb1` has no use for this password. **Give each server only what it needs**: when
somebody breaks into one, you have to change everything that it could read.

So give the web servers a name. At the end of `Caravel.toml`, add a tag:

```toml
[tags]
web = ["web*"]
```

`web*` is every host whose name begins with `web`. You could also list them, as in `["web1", "web2"]`. Then share a file with the tag:

```sh
caravel secrets share data/app.cvl @web
```

```text
shared data/app.cvl with @web in Caravel.toml
```

Now write the file. The old one goes, as the password
gets a new place:

```sh
rm -f data/web1.cvl
EDITOR=nano caravel secrets edit data/app.cvl
```

Make it look like this, then save and quit:

```lua,ignore
return {
  db_password = caravel.encrypt("pieces-of-eight"),
}
```

```text
saved data/app.cvl
its secrets can be read by: anne
Not applied yet: `caravel secrets rekey` lets these read it too: web1, web2
```

`lb1` is not there, and that is right.

The app reads the new file. Create `manifests/profile/app.cvl`, or change it to this:

```lua,ignore
-- manifests/profile/app.cvl
local app = require("data/app")

caravel.core.File{
  path    = "/etc/hello-app.conf",
  content = `password = {app.db_password}\n`,
  mode    = "0600",
}
```

Put it back in the role, at the end of `manifests/role/web.cvl`:

```lua,ignore
require("manifests/profile/app")
```

Let the web servers read the new file. You also removed one, whose key is of no use any more. Apply both, and check everything:

```sh
caravel secrets rekey
caravel lint
```

Then push it to the servers:

```sh
git add .
git commit -m "Share the app's password between the web servers"
git push
tools/all.sh caravel agent once
```

```text
== web1
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/hello-app.conf (created)
...
== web2
applying manifests/role/web.cvl on web2 (Debian 13, caravel 0.9.0)
changed: File /etc/hello-app.conf (created)
...
== lb1
applying manifests/role/lb.cvl on lb1 (Debian 13, caravel 0.9.0)
...
```

`lb1` has the file too, as it fetched the same repository. But its key does not open it:

```sh
ssh lb1 'caravel secrets decrypt /var/lib/caravel/project/*/data/app.cvl'
```

```text
error: your key cannot open data/app.cvl, which is for: anne, web1, web2
```

(`/var/lib/caravel/project` is where the agent keeps the code that it fetched last.)

## Step 3: A secret for one server

The load balancer should also speak HTTPS, for which it needs a certificate and a private key. Only
`lb1` may read that key, and the key is a file, not a word. Make both. This certificate is only good to
practice, as no browser trusts it:

```sh
openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj /CN=lb1 \
  -addext subjectAltName=DNS:lb1 -keyout /tmp/lb1.key -out files/lb1.crt
```

Encrypt the key into the folder of `lb1`, and delete the original:

```sh
caravel secrets encrypt --to data/lb1/lb1.key.age --file /tmp/lb1.key
rm /tmp/lb1.key
```

```text
wrote data/lb1/lb1.key.age
its secrets can be read by: anne
Not applied yet: `caravel secrets rekey` lets these read it too: lb1
```

Everything in `data/lb1` belongs to `lb1`, so you need not add anything to `Caravel.toml`. Only apply it:

```sh
caravel secrets rekey
```

nginx also needs to know what to do. Create `files/https.conf`, which serves the blog:

```text
# files/https.conf
server {
  listen 443 ssl;
  ssl_certificate /etc/nginx/lb1.crt;
  ssl_certificate_key /etc/nginx/lb1.key;
  location / {
    proxy_pass http://blog;
  }
}
```

HTTPS is a part of what the load balancer does, so it goes in the profile that you have. In `manifests/profile/balancer.cvl`, replace the
service at the end with this:

```lua,ignore
local certificate = cvl.File{
  path   = "/etc/nginx/lb1.crt",
  source = "files/lb1.crt",
}

local key = cvl.File{
  path   = "/etc/nginx/lb1.key",
  source = "data/lb1/lb1.key.age",
  mode   = "0600",
}

local https = cvl.File{
  path   = "/etc/nginx/conf.d/https.conf",
  source = "files/https.conf",
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed, certificate.changed, key.changed, https.changed },
}
```

A `source` that ends in `.age` is decrypted as it is copied. nginx is reloaded if any of the four files changed.

```sh
caravel lint
git add .
git commit -m "Serve the blog over HTTPS"
git push
ssh lb1 caravel agent once
curl --cacert files/lb1.crt https://lb1/
```

```text
applying manifests/role/lb.cvl on lb1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/lb1.crt (created)
changed: File /etc/nginx/lb1.key (created)
changed: File /etc/nginx/conf.d/https.conf (created)
changed: Service nginx (reloaded)
...
<h1>The ship's log</h1>
...
```

## Step 4: A second global key

Your colleague Jack is going to help. If yours is the only global key and you lose it, nobody can change the
secrets again, so a second one is a good idea in any case. The steps are those that you know.

**Make it.** Jack runs `caravel secrets key create`, on a computer of their own, and sends you the public
half. The private half never travels. Here, play Jack yourself, with a key in another file:

```sh
caravel secrets key create --key-file ~/jack.txt
```

**Add it,** with the public key that it printed. Jack could also do this, and push it:

```sh
caravel secrets global add jack age1...
```

**Apply it.** This has to be you, as it takes somebody who can open the secrets already:

```sh
caravel secrets rekey
```

```text
jack is new in [secrets.global], and will be able to read everything: age1...
data/app.cvl                   + jack  (already: anne, web1, web2)
data/lb1/lb1.key.age           + jack  (already: anne, lb1)

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

A line in `Caravel.toml` alone gives Jack nothing. Otherwise anybody who can push could add themselves.

Read such a list every time. Whoever is on it can read the secret.

See if it works, as Jack:

```sh
caravel secrets decrypt data/app.cvl --key-file ~/jack.txt
```

```text
return {
  db_password = caravel.encrypt("pieces-of-eight"),
}
```

```sh
git commit -a -m "Give Jack a global key"
git push
```

To let Jack push and log in to the servers, also add their SSH key to `data/admins.cvl`, and apply the
`git` role on `desk`.

## Step 5: Somebody broke into web2

One morning you find a stranger on `web2`. Whoever is root there has its two keys, and everything that they
open. Work in this order.

**1. Cut it off.** On your computer:

```sh
docker stop web2
```

With a real server, take it off the network and keep the disk, to find out what happened.

**2. Take away its access.** On `desk`, delete the entry of `web2` from `data/servers.cvl`. Before anything
else, close the repository to it:

```sh
caravel apply manifests/role/git.cvl
```

```text
applying manifests/role/git.cvl on desk (Debian 13, caravel 0.9.0)
changed: AuthorizedKey git (1 removed)
6 resources: 5 unchanged, 1 changed in 24 ms
```

The stranger could read your code until now, but not change it, as the key of a server can only read.

**3. Take away its key,** and find out what it could read:

```sh
caravel secrets host remove web2
caravel secrets rekey
```

```text
web2 is taken out
data/app.cvl                   - web2  (already: anne, jack, web1)

warning: web2 could read the secrets in these files, and can still open old versions of them, such as those in the history of git. Change the passwords and keys themselves:
  data/app.cvl

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

Only `data/app.cvl` is there. So the password of the app is known now, and the key of `lb1` is not.

**4. Change those secrets.** This is the step that protects you. The stranger may have a copy of the old
repository, and can always open what is in there. Change the password in the database first, and then in
your code:

```sh
EDITOR=nano caravel secrets edit data/app.cvl
```

Your editor shows the old password. Write the new one, then save and quit:

```lua,ignore
return {
  db_password = caravel.encrypt("dead-mans-chest"),
}
```

```text
saved data/app.cvl
its secrets can be read by: anne, jack, web1
```

**5. Tell the others.**

```sh
caravel lint
git commit -a -m "Remove web2, and change the app's password"
git push
tools/all.sh caravel agent once
```

```text
== web1
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/hello-app.conf (content)
...
== lb1
applying manifests/role/lb.cvl on lb1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/conf.d/balancer.conf (content)
changed: Service nginx (reloaded)
...
```

`web1` has the new password, and the load balancer has forgotten `web2`.

## Step 6: Make web2 again

Do not repair a server that somebody broke into, as you never know what is left behind. Make a new one. On
your computer:

```sh
docker rm -f web2
docker run -d --name web2 --hostname web2 --network fleet --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker cp desk:/root/tortuga/tools/join.sh - | docker cp - web2:/root/
docker exec -it web2 bash /root/join.sh web
```

It now shows a line for `data/servers.cvl`, and two commands. The keys are new ones, so the old ones are of no
use to anybody. On `desk`, add the line, and run the commands that it shows:

```sh
caravel secrets host add web2 age1...
caravel secrets rekey
```

```text
web2 is new in [secrets.hosts]: age1...
data/app.cvl                   + web2  (already: anne, jack, web1)

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

It may read `data/app.cvl` because of the tag. Then:

```sh
ssh-keygen -R web2
git commit -a -m "Add web2 again, as a new machine"
git push
caravel apply manifests/role/git.cvl
```

`ssh-keygen -R web2` makes SSH forget the old machine. Otherwise it refuses to connect, as there is
another one with the same name.

In your other window, press Enter, and answer `yes` when SSH asks about `desk`. `web2` fetches the code, with the password that you just
encrypted for it.

Then have the load balancer send it visitors:

```sh
ssh lb1 caravel agent once
curl http://lb1:8080/ http://lb1:8080/
```

A server with a broken disk is replaced in the same way. Then nobody has read its secrets, so you can leave
the password as it is, and only change its line and its key, with `--replace`.

## What you learned

- `caravel secrets share` says which hosts share a file, by name or by tag. `data/<host>/` belongs to one host, and `data/common/` to all.
- `caravel secrets host` and `caravel secrets global` say who should have access, and `caravel secrets rekey` applies it. Read what it
  shows before you answer.
- After a break-in, changing the real passwords is what helps. New keys only protect what comes next.
- When somebody leaves, do the same: remove their keys, and change what they could read.

[Data and secrets](secrets.md) has the details. Next, [Tutorial 8](tutorial-operations.md) is about looking
after your servers from day to day.
