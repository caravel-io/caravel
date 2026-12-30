# The web GUI

The web GUI is at `https://caravel.example.org:9141`. To sign in, you need an account, which an admin makes on
the server:

```sh
sudo caravel-server admins add ada
```

It prints a link to choose a password, and the fingerprint of the certificate. [The first account](first-steps.md#make-your-account) shows
this step by step, and [Accounts](access.md#admins-and-viewers) has all about roles and forgotten passwords. People can also sign in with
[the accounts of your organization](oidc.md).

The browser warns about the certificate, because the server made it itself. Compare the SHA-256 fingerprint in the details of the
warning with the one that `admins add` printed, then accept it. The browser may ask again when the server makes a new
one, which it does once a year and when `names` in `server.toml` changes. To avoid the warning, [use your own
certificate](#a-certificate-that-browsers-trust).

| Page | What is on it |
|---|---|
| Hosts | All hosts that joined, those that failed first, then those that are missing. You can search by name and system |
| A host | Its last 10 runs with what changed or failed, and its facts |
| Changes | The last 50 runs of all hosts that changed something or failed |
| Waiting | Hosts that ask to join, and those that were refused. Admins can approve and refuse them here |
| Modules | The [modules](modules.md) that the server keeps, with their versions and who published them. Nothing can be changed here |
| Versions | The [versions of Caravel](versions.md) that hosts can get from the server. For admins, also the command that installs it on a host |
| Logbook | The [audit log](access.md#who-did-what), for admins only |

A host is `missing` if the server has not heard from it for an hour. A host that is on contacts the server every few
minutes.

After 10 tries to sign in from one address in a minute, that address has to wait for up to a minute.

The web GUI does not run commands on hosts, and does not change their code or settings. [Commands](commands.md) are run on the command line. The audit log
here shows who ran one, when and on which hosts, but not its text, as that may hold a password.

## How long a session lasts

Everyone has to sign in again after 12 hours, and after an hour without use. Both can be set in `/etc/caravel/server.toml`:

```toml
[web]
session = "8h"
idle = "30m"
```

| Key | What it is | Allowed | Default |
|---|---|---|---|
| `session` | The longest that a session can last, however much it is used | `5m` to `30d` | `12h` |
| `idle` | How long it lasts without use | `5m` to as long as `session` | `1h` |

Opening a page or sending a form counts as use. Looking at a page does not, however long. A new value also counts for those who are signed in already, once the server was
restarted.

A page that is left open does not go on showing what is on it. When the time without use is up, the browser goes to a page that says that you were signed out. If the session
goes on, as you work in another tab or window, it says so, and has a link back. Only a page with a form that you may have begun to fill in stays as it is as long as the session
goes on when that time is up. If it ends later, what is on that page can still be read, but the form does nothing any more. This needs no JavaScript, but a browser can be set up to ignore it. The
session itself ends in any case.

For [people from a provider](oidc.md#how-long-a-session-lasts), the server also asks the provider regularly whether they may still sign in.

## A certificate that browsers trust

Set the files in `/etc/caravel/server.toml`:

```toml
[web]
cert = "/etc/caravel/web.pem"
key = "/etc/caravel/web.key"
```

`cert` is the certificate, followed by any others between it and the root. The server does not run as root, so its user
must be able to read the key:

```sh
sudo chown root:caravel-server /etc/caravel/web.key
sudo chmod 640 /etc/caravel/web.key
sudo systemctl restart caravel-server
```

The server reads both files again every hour, so a tool that renews them does not have to restart it. If it cannot read
them then, it goes on with the old ones and its log says why. Hosts do not use this certificate.

## Use another port, or no web GUI

`port` in `[web]` sets another port. The service has no right to use one below 1024, so for 443, put a web server such as
nginx in front, which passes requests on to `https://localhost:9141` with the `Host` header that the browser sent. All
requests then come from one address for `caravel-server`, so everyone shares the limit of 10 tries in a minute.

To turn it off:

```toml
[web]
enabled = false
```
