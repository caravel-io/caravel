# Tutorial 1: a small web server

In this chapter you build a manifest that installs nginx, writes a page and a site
configuration, and reloads nginx only when the configuration changes.

Use a machine you can throw away: a virtual machine or a container running Debian,
Ubuntu or a Red Hat family distribution with systemd. Run the commands as root.

If Lua is new to you, start with [Tutorial 0](lua.md).

## Install the package

Create `web.cvl`:

```lua
local cvl = caravel.core

cvl.Package{
  name = "nginx",
  refresh = true,
}
```

`local cvl = caravel.core` just saves typing. `refresh = true` updates the package index
first, if there is anything to install.

Add each of the following pieces to the end of `web.cvl`.

## Keep the service running

```lua,ignore
local web = cvl.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
}
```

`ensure = "running"` starts it now; `enable = true` starts it at boot. The declaration
returns a **handle**, saved here as `web`, which we use in a moment.

## Write the page

```lua,ignore
local root = "/srv/hello"

cvl.File{
  path = root,
  ensure = "directory",
}

cvl.File{
  path = root .. "/index.html",
  content = `<h1>Ahoy from {facts.os.pretty_name}</h1>\n`,
}
```

Parent directories are never created for you, so declare them first. The backticks make
an interpolated string, and `facts` describes the host you are on.

## Configure the site

```lua,ignore
cvl.File{
  path = "/etc/nginx/conf.d/hello.conf",
  content = "server { listen 8080; root /srv/hello; }\n",
  on_change = web.reload,
}
```

Here `web` is the handle from earlier. `on_change = web.reload` reloads nginx if this file changes. Note there are no
parentheses: you are handing over the function, not calling it.

## The whole manifest

```lua
local cvl = caravel.core
local root = "/srv/hello"

cvl.Package{
  name = "nginx",
  refresh = true,
}

local web = cvl.Service{
  name = "nginx",
  ensure = "running",
  enable = true,
}

cvl.File{
  path = root,
  ensure = "directory",
}

cvl.File{
  path = root .. "/index.html",
  content = `<h1>Ahoy from {facts.os.pretty_name}</h1>\n`,
}

cvl.File{
  path = "/etc/nginx/conf.d/hello.conf",
  content = `server \{ listen 8080; root {root}; }\n`,
  on_change = web.reload,
}
```

Inside a backtick string a literal `{` is written `\{`.

## Preview and apply

```sh
caravel apply web.cvl --check
```

```text
would change: Package nginx (ensure)
would change: Service nginx (ensure, enable)
would change: File /srv/hello (ensure)
would change: File /srv/hello/index.html (ensure, content)
would change: File /etc/nginx/conf.d/hello.conf (ensure, content)
would change: Service nginx (reload)
6 resources: 0 unchanged, 0 changed, 6 would change, 0 failed
```

Check mode works even though nginx is not installed yet: because an earlier step would
change, the service is expected to appear by then.

```sh
caravel apply web.cvl
curl http://localhost:8080/
```

The output lists the same steps as `changed`. (On Debian the package starts and enables
the service itself, so you may see fewer properties listed for it.) Apply once more and
you get `5 resources: 5 unchanged`: no changes, so no reload.

## Make a change

Edit the message in the manifest, then preview with a diff:

```sh
caravel apply web.cvl --check --diff
```

```text
--- /srv/hello/index.html
+++ /srv/hello/index.html
@@ -1 +1 @@
-<h1>Ahoy from Debian GNU/Linux 13 (trixie)</h1>
+<h1>Hello from Debian GNU/Linux 13 (trixie)</h1>
would change: File /srv/hello/index.html (content)
```

Only the page differs, so applying it does not reload nginx. Change `8080` to `8081` and
apply: this time you see `changed: Service nginx (reload)`.

## What you learned

- Resources are declared in the order they should happen.
- A second run changes nothing.
- `on_change` ties an action to a change.
- `--check --diff` shows you what is coming.
