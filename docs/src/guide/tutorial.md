# Tutorial 1: A web server

This is the first of the eight parts of [The Caravel guide](caravel-guide.md).

You will write a manifest that installs a web server (nginx), publishes a page and
configures a site. Then you will break things on purpose and watch Caravel repair them.
You add one piece at a time and apply it after each.

It takes about 20 minutes. Manifests are written in Lua, which you do not need to know: what is new is explained below each piece of code.
[The manifest language](language.md) has all of it, for later.

## Before you start

Use a machine you can throw away, never one that matters. Any of these will do:

- a virtual machine running Debian, Ubuntu, Rocky, Alma or RHEL;
- a small cloud server you can delete afterward;
- [a container](installation.md#in-a-container-for-practice), if you have Docker. It already has
  `caravel`.

On a virtual machine or server, [install Caravel](installation.md). Installing packages
and managing services need root, so open a root shell and make a directory to work in:

```sh
sudo -i          # not needed if you are root already
mkdir ~/tutorial
cd ~/tutorial
caravel --version
```

You also need a text editor. If you have no favorite, use `nano`: `nano web.cvl` opens
the file, Ctrl-O then Enter saves it, and Ctrl-X quits.

## Step 1: Install the package

Create `web.cvl`:

```lua
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}
```

- `local cvl = caravel.core` makes a short name, to save typing.
- `cvl.Package{ ... }` declares a package that should be installed. Caravel uses `apt` or
  `dnf`, whichever the host has.
- You do not need to run `apt update` first. Caravel updates the list of available packages
  itself, but only if there is something to install.

Preview it:

```sh
caravel apply web.cvl --check
```

```text
checking web.cvl on web1 (Debian 13, caravel 0.9.0)
would change: Package nginx (installed)
1 resource: 1 would change in 754 ms
```

Nothing has happened yet. Now do it for real. The first time takes a moment, while the
package downloads:

```sh
caravel apply web.cvl
```

```text
applying web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Package nginx (installed)
1 resource: 1 changed in 3.3 s
```

## Step 2: Write a page

Add this to the end of `web.cvl`:

```lua,ignore
cvl.File{
  path   = "/var/www",
  ensure = "directory",
}

cvl.File{
  path   = "/var/www/hello",
  ensure = "directory",
}

cvl.File{
  path    = "/var/www/hello/index.html",
  content = `<h1>Ahoy from {facts.os.pretty_name}</h1>\n`,
}
```

- Order matters. Caravel works from top to bottom and does not create missing parent
  directories, so declare each directory before what goes in it.
- `facts` holds what Caravel knows about this host. `facts.os.pretty_name` is the name and
  version of its operating system. Run `caravel facts` to see them all.
- The backticks (`` ` ``) around the text matter: inside them, `{ }` is replaced by a
  value.

Apply it with `caravel apply web.cvl`. The new resources are listed as `changed`. (If your
machine already had `/var/www`, that one is not.)

## Step 3: Configure the site

nginx does not know about the page yet. It reads extra settings from files in
`/etc/nginx/conf.d`, so add one:

```lua,ignore
local conf = cvl.File{
  path    = "/etc/nginx/conf.d/hello.conf",
  content = "server { listen 8080; root /var/www/hello; }\n",
}
```

This tells nginx to answer on port 8080 with the files in `/var/www/hello`.

`local conf =` keeps what the declaration gives back, called a **handle**. It has the properties of the
file, and `conf.changed` says whether this run changed it. The next step uses that, so do not apply
the file yet.

## Step 4: Keep the service running

A package puts a program on the disk. A **service** is that program running in the
background. Add it at the end, after the files that it reads:

```lua,ignore
cvl.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

- `ensure = "running"` starts it now, if it is stopped.
- `enable = true` starts it whenever the machine boots.
- nginx only reads its settings when it starts or is told to **reload**.
  `reload_if = { conf.changed }` does that whenever this run changed the file, and only then. With more files,
  list the `changed` of each.

The package first, then its files, then the service: most manifests are built like this.

## The whole manifest

Your `web.cvl` should now look like this:

```lua
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}

cvl.File{
  path   = "/var/www",
  ensure = "directory",
}

cvl.File{
  path   = "/var/www/hello",
  ensure = "directory",
}

cvl.File{
  path    = "/var/www/hello/index.html",
  content = `<h1>Ahoy from {facts.os.pretty_name}</h1>\n`,
}

local conf = cvl.File{
  path    = "/etc/nginx/conf.d/hello.conf",
  content = "server { listen 8080; root /var/www/hello; }\n",
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  enable    = true,
  reload_if = { conf.changed },
}
```

Apply it, then ask for the page:

```sh
caravel apply web.cvl
curl http://localhost:8080/
```

```text
applying web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/conf.d/hello.conf (created)
changed: Service nginx (started)
6 resources: 4 unchanged, 2 changed in 1.1 s
```

```text
<h1>Ahoy from Debian GNU/Linux 13 (trixie)</h1>
```

The last word can differ. On Rocky, Alma and RHEL it says `(started, enabled)`. On Debian and Ubuntu the package enables
the service itself, and outside a container it often starts it too. nginx then runs already, and it says
`(reloaded)`. Either way the service now runs with the new settings, and that is the point: you describe the result, and
Caravel works out what is missing.

Apply once more and you get `6 resources: 6 unchanged, 0 changed`: nothing changed, so there was nothing to reload.

(To open the page from another computer, use this machine's address in place of
`localhost`. A firewall may block port 8080.)

## Step 5: Make a change

Change `Ahoy` to `Hello` in the manifest, then look before you apply:

```sh
caravel apply web.cvl --check --diff
```

```text
checking web.cvl on web1 (Debian 13, caravel 0.9.0)
--- /var/www/hello/index.html
+++ /var/www/hello/index.html
@@ -1 +1 @@
-<h1>Ahoy from Debian GNU/Linux 13 (trixie)</h1>
+<h1>Hello from Debian GNU/Linux 13 (trixie)</h1>
would change: File /var/www/hello/index.html (content)
6 resources: 5 unchanged, 1 would change in 19 ms
```

Only the page differs, so nginx will not be reloaded. Now apply it for real:

```sh
caravel apply web.cvl
```

## Step 6: Break something

Pretend a colleague stopped the web server and deleted the page:

```sh
systemctl stop nginx
rm /var/www/hello/index.html
```

Then apply the same manifest:

```sh
caravel apply web.cvl
```

```text
applying web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /var/www/hello/index.html (created)
changed: Service nginx (started)
6 resources: 4 unchanged, 2 changed in 1.1 s
```

Caravel fixed exactly the two things that were wrong. You did not have to know what they
were.

## Step 7: Make a mistake

Misspell `content` as `contnet` in the page, and apply:

```text
applying web.cvl on web1 (Debian 13, caravel 0.9.0)
failed: File /var/www/hello/index.html at web.cvl:17: unknown field `contnet`, expected one of `path`, `ensure`, `content`, ...
1 resource: 0 changed, 1 failed in 1 ms
```

The message names the file and line, `web.cvl:17`, and what it did not understand. Caravel looks for
mistakes like this in the whole manifest before it starts, so nothing was changed. Correct the spelling and apply again.
[Troubleshooting](troubleshooting.md) explains more messages.

## What you learned

- A manifest describes the result you want. Applying it again changes nothing.
- Resources take effect in the order you write them.
- `reload_if` reloads a service when one of its files has changed.
- `--check --diff` shows you what is coming.

Keep the machine: [Tutorial 2](tutorial-project.md) carries on from here.
