# The Caravel Book

Caravel keeps your Linux servers the way you describe them. You write down what a server should have, and Caravel installs,
configures and starts whatever is missing.

This is a manifest, in a file named `init.cvl`. It describes a web server, whose settings are in another file beside it:

```lua,ignore
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}

local conf = cvl.File{
  path   = "/etc/nginx/conf.d/runbooks.conf",
  source = "files/runbooks.conf",
}

cvl.Service{
  name       = "nginx",
  ensure     = "running",
  enable     = true,
  restart_if = { conf.changed },
}
```

Caravel sets it up with one command, which you run as root:

```text
$ caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Package nginx (installed)
changed: File /etc/nginx/conf.d/runbooks.conf (created)
changed: Service nginx (started)
3 resources: 3 changed in 5.3 s
```

You can run it again as often as you like. When everything is as you described it, there is nothing to do:

```text
$ caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
3 resources: 3 unchanged, 0 changed in 27 ms
```

Now imagine that somebody changes the port by hand, and stops nginx. The next run puts both right, and can show you what was different:

```text
$ caravel apply . --diff
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
--- /etc/nginx/conf.d/runbooks.conf
+++ /etc/nginx/conf.d/runbooks.conf
@@ -1,4 +1,4 @@
 server {
-  listen 80;
+  listen 8080;
   root /opt/runbooks;
 }
changed: File /etc/nginx/conf.d/runbooks.conf (content)
changed: Service nginx (started)
3 resources: 1 unchanged, 2 changed in 1.1 s
```

Caravel also keeps the file that it replaced, in case you want it back.

## Manifests are code

Manifests are written in [Luau](guide/language.md), a small language that you can learn along the way. With a list and a loop, you can give everybody on your team an account
and their SSH key:

```lua
local cvl = caravel.core

local crew = {
  blackbeard = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAkqrUq/HZ7vQio8a1KUSZVA+tlJNAo2qWYSCbBBjAPa",
  mary = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEFNLwnRGBGklVx79Xh/h4XX49LAWrJ2YR8mAX44kcef",
  francis = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIB1Q93rMQb/t/exyFGJRSfCa6hASis5DXF1h5+S0CyKZ",
}

for name, key in pairs(crew) do
  cvl.User{
    name = name,
  }

  cvl.AuthorizedKey{
    user = name,
    key  = key,
  }
end
```

When somebody new joins, you add one line. If you need the same thing in several places, you can turn it into a [module](guide/modules.md), which then works like
the resources that Caravel comes with.

## Mistakes are found early

Everybody mistypes something now and then. `caravel lint` reads all of your code in a moment, and tells you where the mistake is and which names there are:

```text
$ caravel lint
error: Service nginx at init.cvl:12: unknown field `enabled`, expected one of `name`, `ensure`, `enable`, `reload_if`, `restart_if`
```

On the server itself, `caravel apply . --check --diff` shows what would change, line by line, and leaves everything as it is.

## Passwords can be in git

Caravel encrypts your passwords, so they can be in the same repository as the rest of your code. To add or change one, you open its file with `caravel secrets edit`:

```sh
caravel secrets edit data/web1.cvl
```

In your editor, you see the passwords as they are:

```lua,ignore
return {
  port = 8080,
  db_password = caravel.encrypt("pieces-of-eight"),
}
```

When you save and close the file, Caravel encrypts them again, and this is what you commit:

```lua,ignore
return {
  port = 8080,
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24..."),
}
```

You can also encrypt and decrypt files yourself, with `caravel secrets encrypt` and `caravel secrets decrypt`, but `edit` is easier, as it does both for you.

## Least privilege by default

Each server can only read its own secrets. It has a key of its own, and a secret, such as a password or a private key, is encrypted only for the servers that need it, and for you as the
admin. The file above is for `web1`, as its name shows. Your other servers can have the same repository, but they cannot open that file.

This is what happens if you try it on another server, `db1`:

```text
root@db1:~/tortuga# caravel secrets decrypt data/web1.cvl
error: your key cannot open data/web1.cvl, which is for: web1
```

So if somebody ever breaks into one of your servers, they find the secrets of that server, and not those of all the others. When several servers need the same secret, you can
share a file with exactly these. The [Secrets](guide/secrets.md) guide explains how.

## One program for everything

The `caravel` on your laptop is the same program as the one on your servers, and it has everything that you need in both places:

```sh
# On your laptop
caravel init tortuga
caravel fmt
caravel lint
caravel secrets edit data/web1.cvl

# On your servers
caravel apply .
caravel agent install
```

It is a single compiled binary with no runtime dependencies. You do not have to install a language or libraries first, or collect a set of tools and keep their versions together.

## Caravel as an agent

Until now, you ran Caravel yourself. The same program can also run as an [agent](guide/agent.md) on each server, which one command sets up:

```sh
caravel agent install
```

This writes a systemd unit, `/etc/systemd/system/caravel-agent.service`, and a file for the settings, `/etc/caravel/config.toml`. Then it enables and starts the service.

These few lines in `config.toml` are enough to have the agent get your code from git, and apply your manifest every 30 minutes:

```toml
manifest = "init.cvl"
interval = "30m"

[source]
git = "https://github.com/example/my-config"
branch = "main"
```

From then on, you change all of your servers with one `git push`. If somebody changes something by hand that you described, the agent puts it back at its next run. You can
always look at how it is doing:

```text
$ caravel agent status
running since 09:12 UTC, version 0.9.0
manifest: init.cvl
source: https://github.com/example/my-config, main (3f1c2ab)
last run: 11:42 UTC, 2 changed, 1 unchanged
next run: 12:12 UTC, then 30 min after each run
```

## Caravel server

Everything so far works without a central server. But imagine that there is an urgent update for OpenSSL, and you have to know which of your machines still need it. With the optional
[Caravel server](server/introduction.md), you can ask all of them at once:

```text
$ caravel-server packages openssl
HOST  PACKAGE  VERSION          ARCH
db1   openssl  3.5.0-2          amd64
web1  openssl  3.5.1-1+deb13u1  amd64
web2  openssl  3.5.0-2          amd64
```

Two of them have the old version, so you update these two, without logging in to either:

```sh
caravel-server command run 'apt-get update && apt-get install -y openssl' --hosts db1,web2
```

You can do the same in your browser. The web GUI shows all of your hosts, what changed on them, and what failed and why. You can search them by anything that Caravel knows about them, as in
`os.id == "debian" && cpu.logical_cores >= 8`, and run a command on exactly the hosts that you found.

There is a lot more that it can do for you:

- Your hosts need no open ports, and you do not have to change their inbound firewall. Each host connects to the server by itself and keeps that connection open, encrypted and with certificates on both sides.
- It [installs Caravel](server/versions.md) on a new machine with a single line, and upgrades your hosts with a click, also those that cannot reach the internet.
- It lets you [check your code](server/validate.md) against the real facts of every host, before any of them gets it.
- Your team can [sign in](server/oidc.md) with the accounts of your organization, and a logbook shows who did what.

## Try it

[Installing Caravel](guide/installation.md) takes one command, and [your first manifest](guide/first-manifest.md) takes five minutes. Then
[the Caravel guide](guide/caravel-guide.md) takes you from one web server to several. If you know Puppet or Ansible, you may want to see
[what is different](guide/other-tools.md) first.

Caravel is still young, so a new version may ask you to change your code. The [release notes](https://github.com/caravel-io/caravel/releases) say when.
