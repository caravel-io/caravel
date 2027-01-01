# First sign-in and first host

This page follows [Installing the server](installation.md). At its end you are signed in to the web GUI, and see the first host there.

## The first account

`caravel-server init` made the account `admin`, and printed a link to choose its password:

```text
admin can set a password here, once and within a day:
  https://caravel.example.org:9141/welcome/5b0e...
the browser warns about the certificate, which has this SHA-256 fingerprint:
  3E:9A:51:...
```

The link works once, and for a day. If it is lost or too old, this makes a new one, on the server:

```sh
sudo caravel-server admins reset admin
```

One account is enough to begin with. If several people use the server, [give each an account](access.md#admins-and-viewers), so that the logbook tells them apart.

## Sign in

1. Open the link in a browser. The browser warns that it does not know the certificate, as the server made it itself.
2. Look at the certificate in the details of the warning. Its SHA-256 fingerprint must be the one that the command printed. Then accept it.
3. Choose a password of at least 15 characters. This also signs you in.

The list of hosts is empty.

From now on, the web GUI is at `https://caravel.example.org:9141`. To get rid of the warning, use [a certificate that browsers
trust](web.md#certificate-of-the-web-gui).

## Let a host join

[Install Caravel](../guide/installation.md) on the host, or have [one command](versions.md#install-caravel-on-a-host) do that and all of the below. Then print the pre-shared key on the server:

```sh
sudo caravel-server psk show
```

On the host, save the key as `/root/psk`, and join with it:

```sh
sudo chmod 600 /root/psk
sudo caravel agent enroll caravel.example.org --psk-file /root/psk
sudo rm /root/psk
```

```text
set the server in /etc/caravel/config.toml
joined caravel.example.org:9140 as web1
the agent is running, as caravel-agent.service
```

## See the host

Reload the page in the browser: `web1` is in the list. A click on its name shows its facts and its runs. The same on the command line of the
server:

```sh
sudo caravel-server hosts
```

```text
NAME  STATE    LAST RUN                 SYSTEM               CARAVEL  LAST SEEN
web1  managed  11:40, nothing to apply  Debian GNU/Linux 13  0.9.0    online
```

`nothing to apply` means that the agent has no manifest yet. The page about the [agent](../guide/agent.md) says how to give it one.

## More about the server

- [Make a backup](maintenance.md#back-up-the-server). Without one, every host has to join again if the disk of the server breaks.
- [Add accounts for other people](access.md#admins-and-viewers), who may do everything or only look.
- [Add the other hosts](hosts.md), with the key or by approving each.
