# The Caravel Book

Caravel keeps your Linux servers the way you describe them. You write down what a server should have, and Caravel installs,
configures and starts whatever is missing.

This describes a web server, whose settings are in a file beside it:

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

Caravel sets it up with one command:

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Package nginx (installed)
changed: File /etc/nginx/conf.d/runbooks.conf (created)
changed: Service nginx (started)
3 resources: 3 changed in 5.3 s
```

You can run it again as often as you like. When everything is as you described it, there is nothing to do:

```text
$ sudo caravel apply .
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
3 resources: 3 unchanged, 0 changed in 27 ms
```

Now imagine that somebody changes the port by hand, and stops nginx. The next run puts both right, and can show you what was different:

```text
$ sudo caravel apply . --diff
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

## All of your servers

Put your code in a git repository, and the [agent](guide/agent.md) on each server applies it every 30 minutes. From then on, you change your servers
with `git push`. Passwords can be in the same repository, as they are [encrypted](guide/secrets.md), and each server can read only its own.

`caravel lint` finds mistakes before they reach a server, and `--check` shows what would change without touching anything.

All of this is one program, and it needs no central server. If you would like to see all your machines in one place, you can add the
[Caravel server](server/introduction.md) later, with its web GUI.

## Try it

[Installing Caravel](guide/installation.md) takes one command, and [your first manifest](guide/first-manifest.md) takes five minutes. Then
[the Caravel guide](guide/caravel-guide.md) takes you from one web server to several. If you know Puppet or Ansible, you may want to see
[what is different](guide/other-tools.md) first.

Caravel is still young, so a new version may ask you to change your code. The [release notes](https://github.com/caravel-io/caravel/releases) say when.
