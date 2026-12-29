# Accounts and the audit log

The commands of `caravel-server` need root on the server. Accounts are for the [web GUI](web.md), and access tokens are for
[checking code](validate.md) from other computers.

## Admins and viewers

Nobody can sign in to the web GUI until you add them, on the server:

```sh
sudo caravel-server admins add ada
```

```text
added ada
ada can set a password here, once and within a day:
  https://caravel.example.org:9141/welcome/5b0e...
the browser warns about the certificate, which has this SHA-256 fingerprint:
  3E:9A:51:...
```

Give the link to that person only, as whoever opens it first can choose the password. It needs at least 15
characters. If the link says that it does not work, someone may have used it: `admins reset` makes a new one, and shuts
out whoever has signed in.

There are two roles. An `admin` can use all pages of the web GUI, and approve or refuse hosts there. A `viewer` sees the hosts, their facts and their runs, and cannot
change anything or see the audit log:

```sh
sudo caravel-server admins add grace --role viewer
```

`caravel-server admins` lists everyone. `admins remove grace` removes someone, and `admins reset ada` is for a password
that was forgotten or that others know. Both sign the person out at once. To change a role, remove the person and add
them again.

## Who did what

The server writes down what admins do: who, when, what, and to which host.

```sh
sudo caravel-server audit
```

```text
2026-12-28 09:14  ada, command line: show psk
2026-12-28 09:31  ada, command line: approve host web2, fingerprint 27ca-90b1-4f0e-8d36-55ab-c7f2-1e08-6d9b
2026-12-28 10:02  grace, command line: remove host db3, fingerprint 81d0-3c4e-77aa-02b9-e6f1-5a5b-c43d-90e7
```

It shows the newest 50 entries, or more with `--lines 500`. `--output json` is for scripts. The name is that of the
person who logged in, also after `sudo`. If the system does not record logins, it is the user that `sudo` was called by.

No command changes or deletes entries, and nothing removes old ones. Root on the server, and the user
`caravel-server`, can still change the database itself. If you need a log that even they cannot change, copy the entries
to another machine regularly.
