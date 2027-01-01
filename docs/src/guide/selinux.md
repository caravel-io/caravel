# SELinux

This page is for someone who manages servers with Red Hat Enterprise Linux or one of its rebuilds, such as
Rocky Linux and AlmaLinux, and has always switched SELinux off. It explains what SELinux does, shows with an
example how it gets in the way, how to find out what it refused, and how to allow that with Caravel, so that
it can stay on.

The three resources that this page is about are `SelinuxPort`, `SelinuxLabel` and `SelinuxBoolean`.
[Tested systems](#tested-systems) is at the end.

The output on this page comes from Rocky Linux 9, on a very slow virtual machine. Pay no attention to the times.

Debian and Ubuntu do not use SELinux unless you set it up yourself. Ubuntu, and Debian since version 10, use
[AppArmor](#debian-ubuntu-and-apparmor) instead.

## What SELinux does

You know the permissions of files: an owner, a group and a mode. The kernel looks at them each time a
program opens a file. Whoever owns a file decides who else may use it, and root may do everything.

SELinux is a second check in the kernel, after that one. Both must agree. It does not look at users and
modes, but at what kind of program wants to use what kind of thing. A web server may read web pages and
write its own logs. It may not read `/etc/shadow`, and not your backups, even when it runs as root and
even when the mode of those files allows everyone to read them. If someone finds a hole in the web server and
makes it run their commands, those commands may do no more than a web server needs to. That is what you give
up when you switch it off.

For this, everything has a **label**: each process, each file and each network port. The part of the label that
matters here is the **type**, which ends in `_t`. A list of rules, the **policy**, says which types of
process may do what with which types of file and port. What no rule allows is refused. The policy comes with the
system, in the package `selinux-policy-targeted`, and knows several hundred services. The name says that it
targets those services: what you start yourself in a shell, and a service that the policy does not know, may do
all that the ordinary permissions allow.

You can see the labels by adding `-Z` to commands that you know:

```text
$ ls -Z /etc/passwd /etc/shadow /usr/sbin/sshd
system_u:object_r:passwd_file_t:s0 /etc/passwd
     system_u:object_r:shadow_t:s0 /etc/shadow
  system_u:object_r:sshd_exec_t:s0 /usr/sbin/sshd
```

```text
$ ps -eZ | grep sshd
system_u:system_r:sshd_t:s0-s0:c0.c1023 941 ?    00:00:00 sshd
system_u:system_r:sshd_t:s0-s0:c0.c1023 2069 ?   00:00:00 sshd-session
```

A label has four parts with colons between them: an SELinux user, a role, the type and a level. In
`system_u:object_r:shadow_t:s0`, the type is `shadow_t`. You can ignore the other three.

A file keeps its label with it on the disk, as it does its owner and mode. A new file gets the type of the
folder it is made in. The policy also has a list that says which type belongs to which path, and the command
`restorecon` gives files the types from that list.

So a service that uses the usual files, folders and ports just works. The trouble begins when you
do something in a place of your own: a website in `/srv/site`, a service on port 8081. The policy cannot
know that `/srv/site` holds web pages, and refuses to let the web server read them. The solution is
not to switch SELinux off, but to tell it what these things are.

## Check whether SELinux is on

```text
$ getenforce
Enforcing

$ caravel facts system.selinux
enforcing
```

There are three possibilities:

| `getenforce` | The fact | What it means |
|---|---|---|
| `Enforcing` | `enforcing` | It refuses what the policy does not allow, and logs it. |
| `Permissive` | `permissive` | It refuses nothing, but logs what it would have refused. |
| `Disabled` | `disabled` | It does nothing at all, and new files get no labels. |

In a manifest this is `facts.system.selinux`. It is also `disabled` on a system that has no SELinux, such as
Debian.

## Example: a website in its own folder

Here nginx serves a website from `/srv/site` on port 8081, and passes requests below `/api/` on to another
program on the same machine, which listens on port 5123. To try it yourself you need a virtual machine with Rocky
Linux or another rebuild. A container does not do, as a container cannot have an SELinux of its own.

`files/site.conf`:

```nginx
server {
  listen 8081;
  root /srv/site;
  location /api/ {
    proxy_pass http://127.0.0.1:5123/;
  }
}
```

`init.cvl`, with an empty `Caravel.toml` beside it:

```lua,ignore
caravel.core.Package{
  name = "nginx",
}

caravel.core.File{
  path   = "/srv/site",
  ensure = "directory",
}
caravel.core.File{
  path    = "/srv/site/index.html",
  content = "It works\n",
}
caravel.core.File{
  path   = "/etc/nginx/conf.d/site.conf",
  source = "files/site.conf",
}

caravel.core.Service{
  name   = "nginx",
  ensure = "running",
  enable = true,
}
```

There is nothing wrong with it, and on Debian it works. Here it does not:

```text
$ sudo caravel apply .
applying init.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
changed: Package nginx (installed)
changed: File /srv/site (created)
changed: File /srv/site/index.html (created)
changed: File /etc/nginx/conf.d/site.conf (created)
failed: Service nginx at init.cvl:18: systemctl start -- nginx.service failed (exit status: 1): Job for nginx.service failed because the control process exited with error code.
See "systemctl status nginx.service" and "journalctl -xeu nginx.service" for details.
Dec 28 07:33:58 localhost systemd[1]: Starting The nginx HTTP and reverse proxy server...
Dec 28 07:33:59 localhost nginx[5918]: nginx: the configuration file /etc/nginx/nginx.conf syntax is ok
Dec 28 07:33:59 localhost nginx[5918]: nginx: [emerg] bind() to 0.0.0.0:8081 failed (13: Permission denied)
Dec 28 07:34:00 localhost nginx[5918]: nginx: configuration file /etc/nginx/nginx.conf test failed
Dec 28 07:34:00 localhost systemd[1]: nginx.service: Control process exited, code=exited, status=1/FAILURE
Dec 28 07:34:00 localhost systemd[1]: nginx.service: Failed with result 'exit-code'.
Dec 28 07:34:00 localhost systemd[1]: Failed to start The nginx HTTP and reverse proxy server.
Dec 28 07:34:00 localhost systemd[1]: nginx.service: Consumed 1.048s CPU time.
5 resources: 4 changed, 1 failed in 3 min 13 s
```

The line that matters is `bind() to 0.0.0.0:8081 failed (13: Permission denied)`. nginx starts as root, and
root may use every port, so the ordinary permissions cannot be the reason. When root gets
`Permission denied`, think of SELinux.

## Find what SELinux refused

SELinux writes everything it refuses to the audit log, `/var/log/audit/audit.log`. `ausearch` searches in it.
`-m avc` picks what SELinux refused, and `-ts recent` the last ten minutes:

```text
$ sudo ausearch -m avc -ts recent | grep denied
type=AVC msg=audit(1798443239.960:218): avc:  denied  { name_bind } for  pid=5918 comm="nginx" src=8081 scontext=system_u:system_r:httpd_t:s0 tcontext=system_u:object_r:transproxy_port_t:s0 tclass=tcp_socket permissive=0
```

It is long, but the parts that you need are always the same:

| Part | What it says |
|---|---|
| `denied { name_bind }` | What was refused. `name_bind` is listening on a port, `name_connect` connecting to one, and `read`, `open`, `getattr`, `write` and the like are about files. |
| `comm="nginx"` | The program. |
| `src=8081` | The port. For a file there is a `path=` or `name=`, and for a connection `dest=`. |
| `scontext=...:httpd_t:s0` | The type of the program: `httpd_t`. All web servers have this type, not only Apache. |
| `tcontext=...:transproxy_port_t:s0` | The type of what it wanted to use. |
| `tclass=tcp_socket` | What kind of thing that is, such as `file`, `dir` or `tcp_socket`. |
| `permissive=0` | It was really refused. With `1` it was only logged. |

So: a program with the type `httpd_t` wanted to listen on port 8081, which has the type `transproxy_port_t`.
The policy has given port 8081 to another kind of service.

A few refusals are left out of the log on purpose, as they happen often and do no harm. If
something is refused and there is nothing in the log, `semodule -DB` makes SELinux log those too, and
`semodule -B` ends that.

### Check whether SELinux is the cause

If you are not sure, have SELinux only log for a moment, and try again:

```sh
sudo setenforce 0    # permissive: refuses nothing
# try what did not work
sudo setenforce 1    # enforcing again
```

If it works after the first command and not after the second, it is SELinux. If it does not work
either way, look elsewhere. While SELinux is permissive, it also logs everything that the service would run
into later, so you find all of it at once rather than one thing at a time. The whole system is not
protected meanwhile, so do not forget the second command. `setenforce` does not survive a restart.

## Ports with `SelinuxPort`

Port 8081 must become a port for web servers. Which type is that? `semanage port -l` lists all types with their
ports, and we know that web servers may use port 80:

```text
$ sudo semanage port -l | grep ^http
http_cache_port_t              tcp      8080, 8118, 8123, 10001-10010
http_cache_port_t              udp      3130
http_port_t                    tcp      80, 81, 443, 488, 8008, 8009, 8443, 9000

$ sudo semanage port -l | grep -w 8081
transproxy_port_t              tcp      8081
```

So the type is `http_port_t`. Add this at the top of `init.cvl`:

```lua,ignore
caravel.core.SelinuxPort{
  port = 8081,
  type = "http_port_t",
}
```

```text
$ sudo caravel apply .
applying init.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
changed: SelinuxPort 8081/tcp (created)
changed: Service nginx (started)
6 resources: 4 unchanged, 2 changed in 46.5 s
```

nginx starts. A change to the policy takes some seconds, as the system compiles all of it again. A run in which
nothing changes only looks at a small file.

This does not open the port in the firewall, which is something else again.

## Labels of files with `SelinuxLabel`

nginx runs, but the page does not come:

```text
$ curl http://127.0.0.1:8081/
<html>
<head><title>403 Forbidden</title></head>
<body>
<center><h1>403 Forbidden</h1></center>
<hr><center>nginx/1.20.1</center>
</body>
</html>

$ sudo tail -1 /var/log/nginx/error.log
2026/12/28 07:35:12 [error] 9447#9447: *2 "/srv/site/index.html" is forbidden (13: Permission denied), client: 127.0.0.1, server: , request: "GET / HTTP/1.1", host: "127.0.0.1:8081"
```

The mode and the owner are right, everyone may read the file:

```text
$ ls -ld /srv/site
drwxr-xr-x. 2 root root 24 Dec 28 07:33 /srv/site

$ ls -l /srv/site/index.html
-rw-r--r--. 1 root root 9 Dec 28 07:33 /srv/site/index.html
```

So look in the audit log again:

```text
$ sudo ausearch -m avc -ts recent | grep denied | grep tclass=file
type=AVC msg=audit(1798443312.830:228): avc:  denied  { getattr } for  pid=9447 comm="nginx" path="/srv/site/index.html" dev="vda3" ino=16918730 scontext=system_u:system_r:httpd_t:s0 tcontext=unconfined_u:object_r:var_t:s0 tclass=file permissive=0
```

nginx, with the type `httpd_t`, wanted to look at `/srv/site/index.html`, which has the type `var_t`. That is
the general type for everything in `/srv` and `/var` that has none of its own, and web servers may
not read it.

To find the right type, ask which one the usual place for such files has. For web pages that is `/var/www/html`,
and `matchpathcon` says what type the policy has for a path, whether there is anything or not:

```text
$ matchpathcon /var/www/html/index.html /srv/site/index.html
/var/www/html/index.html	system_u:object_r:httpd_sys_content_t:s0
/srv/site/index.html	system_u:object_r:var_t:s0
```

Add the second resource below the first:

```lua,ignore
caravel.core.SelinuxPort{
  port = 8081,
  type = "http_port_t",
}
caravel.core.SelinuxLabel{
  path = "/srv/site",
  type = "httpd_sys_content_t",
}
```

```text
$ sudo caravel apply .
applying init.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
changed: SelinuxLabel /srv/site (created)
7 resources: 6 unchanged, 1 changed in 57.1 s

$ ls -Z /srv/site/index.html
unconfined_u:object_r:httpd_sys_content_t:s0 /srv/site/index.html

$ curl http://127.0.0.1:8081/
It works
```

This has done two things. It added a rule to the list of paths, for `/srv/site` and everything in it, and it gave
the files that were there already the type of that rule.

The types that you need for a web server are mostly these. The manual page `httpd_selinux`, from the package
`selinux-policy-doc`, explains them all, and there is such a page for every service that the policy knows.

| Type | For |
|---|---|
| `httpd_sys_content_t` | Files that the web server only reads |
| `httpd_sys_rw_content_t` | Files that it also writes, such as a folder for uploads |
| `httpd_log_t` | Its logs, if they are not in `/var/log/nginx` or `/var/log/httpd` |

Give the type for writing only to the folders that need it. For a folder inside the other one, declare
both. The rule for the inner folder counts there, whichever of them you declare first:

```lua,ignore
caravel.core.SelinuxLabel{
  path = "/srv/site",
  type = "httpd_sys_content_t",
}
caravel.core.SelinuxLabel{
  path = "/srv/site/uploads",
  type = "httpd_sys_rw_content_t",
}
```

The policy already lets web servers read the files in `/opt` and `/usr`, but not write there. So the same website
in `/opt/site` works without a `SelinuxLabel`. The rules differ from place to place, and only a look at
the log tells you.

## Booleans with `SelinuxBoolean`

The page works now, but what is behind `/api/` does not:

```text
$ curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:8081/api/hello
502
```

This time nginx could not connect to port 5123. `audit2why` reads lines from the audit log and explains
them:

```text
$ sudo ausearch -m avc -ts recent | grep name_connect | audit2why
type=AVC msg=audit(1798443372.700:239): avc:  denied  { name_connect } for  pid=9447 comm="nginx" dest=5123 scontext=system_u:system_r:httpd_t:s0 tcontext=system_u:object_r:unreserved_port_t:s0 tclass=tcp_socket permissive=0

	Was caused by:
	One of the following booleans was set incorrectly.
	Description:
	Allow httpd to can network connect

	Allow access by executing:
	# setsebool -P httpd_can_network_connect 1
	Description:
	Allow nis to enabled

	Allow access by executing:
	# setsebool -P nis_enabled 1
```

The policy has several hundred switches, called booleans, for what some need and most do not. A web
server that starts making connections by itself is unusual, and what an attacker would do, so it is off until you
allow it. `audit2why` names the switches that would allow what was refused. When it names more than one, read the
descriptions and take the one that is about your service. Here it also
names `nis_enabled`, which is for something else, a way to share users between machines.

`getsebool -a` lists all of them, and `semanage boolean -l` has the descriptions. The ones for web
servers that you are most likely to need:

| Boolean | Allows web servers to |
|---|---|
| `httpd_can_network_connect` | connect to any port, such as that of an application behind them |
| `httpd_can_network_connect_db` | connect to a database on another port or server |
| `httpd_can_sendmail` | send mail |
| `httpd_use_nfs` | use files on NFS |

## The whole manifest

With an `if`, the same manifest also works on systems without SELinux. The package has `semanage`, which
`SelinuxPort` and `SelinuxLabel` need and which a minimal installation does not have. `SelinuxBoolean` does not need
it.

```lua,ignore
if facts.system.selinux ~= "disabled" then
  caravel.core.Package{
    name = "policycoreutils-python-utils",
  }
  caravel.core.SelinuxPort{
    port = 8081,
    type = "http_port_t",
  }
  caravel.core.SelinuxLabel{
    path = "/srv/site",
    type = "httpd_sys_content_t",
  }
  caravel.core.SelinuxBoolean{
    name  = "httpd_can_network_connect",
    value = true,
  }
end

caravel.core.Package{
  name = "nginx",
}

caravel.core.File{
  path   = "/srv/site",
  ensure = "directory",
}
caravel.core.File{
  path    = "/srv/site/index.html",
  content = "It works\n",
}
caravel.core.File{
  path   = "/etc/nginx/conf.d/site.conf",
  source = "files/site.conf",
}

caravel.core.Service{
  name   = "nginx",
  ensure = "running",
  enable = true,
}
```

The rules come first, so that the files have the right type from the moment they are made and the service can
start at once. In this example the other rules were there already, so only the boolean is new. The second run
changes nothing:

```text
$ sudo caravel apply .
applying init.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
changed: SelinuxBoolean httpd_can_network_connect (value false -> true, persistent true)
9 resources: 8 unchanged, 1 changed in 35.9 s

$ curl http://127.0.0.1:8081/api/hello
from the backend

$ sudo caravel apply .
applying init.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
9 resources: 9 unchanged, 0 changed in 3.7 s
```

All of this survives a restart. Without the `if`, a system without SELinux says what is wrong. This is Debian, with
only the `SelinuxPort` in the manifest:

```text
$ sudo caravel apply . --check
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
failed: SelinuxPort 8081/tcp at init.cvl:1: SelinuxPort needs SELinux, which is not enabled on this system; declare it only where it is, with `if facts.system.selinux ~= "disabled" then`
1 resource: 0 would change, 1 failed in 4 ms
```

### List SELinux changes

The policy of the system and your own rules are kept apart. These commands list only your own, whether
Caravel made them or someone by hand:

```text
$ sudo semanage port -l -C
SELinux Port Type              Proto    Port Number

http_port_t                    tcp      8081

$ sudo semanage fcontext -l -C
SELinux fcontext                                   type               Context

/srv/site(/.*)?                                    all files          system_u:object_r:httpd_sys_content_t:s0

$ sudo semanage boolean -l -C
SELinux boolean                State  Default Description

httpd_can_network_connect      (on   ,   on)  Allow httpd to can network connect
```

Caravel always records what you declare, even when the policy says the same already. So the first run can
report a change to something that was right, such as `persistent true` for a boolean that was on. After that it
no longer depends on what the policy says, which an update of the system can change.

### Undo SELinux changes

Deleting the lines from the manifest leaves the rules where they are, as with every resource. To remove them:

```lua,ignore
caravel.core.SelinuxPort{
  port   = 8081,
  ensure = "absent",
}
caravel.core.SelinuxLabel{
  path   = "/srv/site",
  ensure = "absent",
}
caravel.core.SelinuxBoolean{
  name  = "httpd_can_network_connect",
  value = false,
}
```

Port 8081 then has the type of the policy again, and so do the files in `/srv/site`. A boolean is
always on or off, so set it to what it was.

## Labels that Caravel sets by itself

You do not have to declare anything for files in their usual places. Caravel gives what it makes the type that
the list of the policy has for that path, together with your own rules. This goes for `File`, also when it copies a
folder or downloads something, for `Archive` and `GitRepo`, and for all resources that write files,
such as `Cron`, `Timer`, `Sysctl` and `AuthorizedKey`. `Package` and `User` use the programs of the system, which do
this too.

A file that exists keeps its type when Caravel changes its content, just as it keeps its owner and mode when you
do not declare them. If that type was wrong, it stays wrong. The next section has the most
common reason.

When `File` changes the target of a link, the link keeps its type too. `/etc/localtime` has one of its own, for example.

## The SELinux domain of Caravel

SELinux has no rules for Caravel, so it can do all that root can do without SELinux:

| How it was started | Its type |
|---|---|
| `sudo caravel apply` in a shell | `unconfined_t`, that of your shell |
| The agent, also when it runs a module in Rust | `unconfined_service_t`, that of a service the policy does not know |
| [`caravel-server`](../server/introduction.md) | `unconfined_service_t` |

You do not have to declare anything for the agent or the server, also not for port 9140. The server is held back
by its unit instead: it runs as a user of its own, with no rights of root, and can only write to its own folder.

The services that Caravel starts get the type that the policy has for them, as they are started by systemd and not
by Caravel.

An admin can also have an SELinux user that is confined, such as `staff_u`. `sudo` then does not lead to all the rights
of root unless it changes the role as well. Caravel needs those rights, so run it in a role that has them, or leave it to the
agent.

## Special cases

### Moved files

`cp` makes a new file, which gets the type of the folder it is made in. `mv` keeps the old label. So a file that you
write in your home folder and then move has the type for home folders in its new place, which services may not
read:

```text
$ sudo mv /root/news.html /srv/site/

$ ls -Z /srv/site/news.html
unconfined_u:object_r:admin_home_t:s0 /srv/site/news.html

$ curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:8081/news.html
403
```

In a folder with a `SelinuxLabel`, the next run finds and corrects it:

```text
$ sudo caravel apply .
applying init.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
changed: SelinuxLabel /srv/site (1 relabeled)
9 resources: 8 unchanged, 1 changed in 2.4 s

$ curl http://127.0.0.1:8081/news.html
news
```

For that, every run looks at the types of all files in the folder. That is quick: 20,000 files took 10 seconds
on a very slow, emulated machine. Elsewhere, correct it by hand:

```sh
sudo restorecon -Rv /etc/nginx
```

`-R` goes into folders and `-v` shows what changes. It is safe to run at any time. Add `-n` to only see what
it would do. There is also `chcon`, which gives a file any type you like, but does not add a rule. The next
`restorecon` undoes it, so prefer `SelinuxLabel`.

### Programs that systemd starts

systemd may not start a program that is in a home folder, in `/tmp`, or in `/srv`. The service fails with `status=203/EXEC` and `Permission denied`. Programs in `/usr/local/bin` or below `/opt` do not have this problem. If you moved a program there with
`mv`, it still has the type of the folder that it came from, so run `restorecon` on it. The same goes for the program `caravel` itself, but
`caravel agent install` does that for you.

### New disks

Files on a new disk have no labels. When `Mount` mounts such a disk, it gives the top folder the type for its path,
and files that Caravel makes there get theirs. If the disk has files on it from a system without SELinux, declare a
`SelinuxLabel` for the folder, or run `restorecon -R` on it once.

A filesystem in memory (`tmpfs`) loses its labels with everything else at a restart, and one on the network, such as
NFS, usually has none. Give everything on it one type with a mount option:

```lua
caravel.core.File{
  path   = "/srv/cache",
  ensure = "directory",
}
caravel.core.Mount{
  path    = "/srv/cache",
  source  = "tmpfs",
  type    = "tmpfs",
  options = { "size=100m", "context=system_u:object_r:httpd_sys_rw_content_t:s0" },
}
```

### Home folders outside `/home`

If the home folders are not in `/home`, the policy does not know that they are home folders. Users can then not log in
with an SSH key, because `sshd` may not read `authorized_keys`. Give the new place the same rules as
`/home`. There is no resource for this, as an `Exec` is enough:

```lua,ignore
caravel.core.File{
  path   = "/data",
  ensure = "directory",
}
caravel.core.File{
  path   = "/data/home",
  ensure = "directory",
}
caravel.core.Exec{
  command = "semanage fcontext -a -e /home /data/home && restorecon -R /data/home",
  unless  = "semanage fcontext -l -C | grep -q '^/data/home = /home'",
}
caravel.core.User{
  name = "blackbeard",
  home = "/data/home/blackbeard",
}
```

Declare it before the users, so that their folders have the right types from the start.

### Paths with links

SELinux goes by the real path of a file. If `/srv/site` is a link to `/data/site`, a rule for `/srv/site` does
nothing. `SelinuxLabel` refuses such a path and says which one to use.

### Containers

Files that containers use have types such as `container_file_t`, which Podman sets when you mount a folder with
`:Z`. `restorecon` leaves files with these types as they are, and so does `SelinuxLabel`.

### `audit2allow`

Many instructions on the web end with `audit2allow -M`, which makes new rules from everything in the log and adds them
to the policy. This allows all that was refused, also what should have been. Look first
whether a port, a file or a switch is the cause, as here. If the policy really has no rule for what a program of your
own needs, a module for the policy is the way. Caravel has no resource for those. Copy the module with a `File`, and
install it with an `Exec` and `semodule -i`.

## Turn SELinux on again

If a server runs in permissive mode, use the time to look in the audit log for what would be refused, and add rules for
it. When there is nothing left, this makes it enforcing, now and after a restart:

```lua,ignore
if facts.system.selinux ~= "disabled" then
  caravel.core.FileLine{
    path  = "/etc/selinux/config",
    line  = "SELINUX=enforcing",
    match = "^SELINUX=",
  }
  caravel.core.Exec{
    command = "setenforce 1",
    onlyif  = "test $(getenforce) = Permissive",
  }
end
```

```text
$ sudo caravel apply mode.cvl
applying mode.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
changed: FileLine /etc/selinux/config: SELINUX=enforcing (content)
changed: Exec setenforce 1
2 resources: 2 changed in 413 ms

$ getenforce
Enforcing

$ sudo caravel apply mode.cvl
applying mode.cvl on localhost (Rocky Linux 9.9, caravel 0.9.0)
2 resources: 2 unchanged, 0 changed in 133 ms
```

If SELinux is **disabled**, do not go to enforcing at once. Files that were made while it was off have no labels, and
the system may not start. The whole disk has to be labeled first, during a restart in permissive mode. The
documentation of Red Hat describes the steps, in "Changing SELinux states and modes". Try them on a
server that you can miss, or start with a new one, where SELinux is on already.

## Debian, Ubuntu and AppArmor

Debian and Ubuntu use AppArmor, which has the same purpose and works differently: it has a file for
each program with the paths that the program may use, and there are no labels. Far fewer programs have such a
file, and nginx on Debian 13 has none, so you meet it less often. To allow more to a program, add lines to its file in
`/etc/apparmor.d/local`, with a `File`, and have AppArmor read it again. `facts.system.apparmor` says
whether it is on.

## Tested systems

Containers cannot have an SELinux that enforces, so all of this runs in virtual machines, before each release that
changes something about it. They have Rocky Linux 8.10, 9 and 10, installed from the cloud image, with the policy `targeted` and
SELinux enforcing. The script is
[`tests/vm/selinux.sh`](https://github.com/caravel-io/caravel/blob/main/tests/vm/selinux.sh).

- The example on this page, with a restart of the machine in the middle, and then taking all of it back. The policy is
  then the same as before.
- The three resources: adding, changing and removing rules, rules inside each other, and mistakes.
- Whether what the other resources make has the type that the policy has for it, and whether it works: logging in with a
  key, a web server that reads the files, services, timers and cron jobs. This was run from a shell and as a service.
- The agent with code from git, a module in Rust, a manifest that cron applies, files that `caravel history` puts back, and
  `caravel-server` with a host that joins it. SELinux may not refuse anything in these tests.

These were not tested: Red Hat Enterprise Linux itself and other rebuilds, Fedora, computers with Intel or AMD
processors, the policies `minimum` and `mls`, confined admins, NFS, and Debian or Ubuntu with SELinux installed.
