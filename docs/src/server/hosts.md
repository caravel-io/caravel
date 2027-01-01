# Adding and removing hosts

This page is for hosts that [have Caravel](../guide/installation.md). One command can also [install it from the server and
join](versions.md#install-caravel-on-a-host).

## Let a host join with the key

This is the way for most hosts, and the only one that needs no work on the server. Print the key on the
server:

```sh
sudo caravel-server psk show
```

On the host, save the key as `/root/psk`. Make sure that only root can read it, join, and delete the file:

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

The [agent](../guide/agent.md) is installed if it was not there yet. It needs no manifest: without one, the server
simply gets a report of the [facts](../guide/facts.md) of the host, such as its operating system, memory and IP addresses.

The key also proves to the host that this is the right server. It is not kept on the host.

To set up hosts without typing anything, have your installer or cloud-init write the file, and run the
same two commands. `--psk-file -` reads the key from standard input. There is no option for the key
itself, as other users could see it in the list of processes. If the server cannot be reached, `enroll`
fails, and you can run it again.

The host joins under its own host name. To use another name, give `--name`. If the server listens on another
port than 9140, give `--port`:

```sh
sudo caravel agent enroll caravel.example.org --port 8440 \
  --name db1 --psk-file /root/psk
```

`enroll` writes the address and port to `[server]` in `/etc/caravel/config.toml`, and keeps the rest of that
file as it is. The key and certificate of the host are in `/var/lib/caravel/state/identity.json`, which only root can
read. If the host has joined this server already, `enroll` says so and changes nothing else.

## Let a host join without the key

If you do not want the key on a host, approve it by hand. On the server, print the fingerprint of the CA:

```sh
sudo caravel-server fingerprint
```

On the host, ask to join:

```sh
sudo caravel agent enroll caravel.example.org
```

It shows the fingerprint of the server that answered. Compare the two, and answer `y` if they are the same.
Then it shows its own:

```text
web2 joins caravel.example.org:9140 once an admin approves it there
fingerprint of this host: 27ca-90b1-4f0e-8d36-55ab-c7f2-1e08-6d9b
```

On the server, approve it. Compare this fingerprint too:

```sh
sudo caravel-server hosts approve web2
```

The host notices within half a minute. Until then it waits, also after a restart. `sudo caravel-server hosts refuse web2` turns
it down. If that was a mistake, `hosts approve web2` still lets it in, and the host notices within 5 minutes.

In a script, give the fingerprints: `caravel agent enroll ... --fingerprint` and
`caravel-server hosts approve ... --fingerprint`.

## Change the key

Do this when someone leaves, or when the key was in a place that others can read:

```sh
sudo caravel-server psk rotate
```

The old key stops working at once. Hosts that have joined do not notice.

## Remove or replace a host

```sh
sudo caravel-server hosts remove web2
```

It asks first. In a script, add `--yes`. After that, the server accepts nothing from the host any more, and its reports are deleted. The host goes on applying its
manifest. To stop it from
asking for the server, also remove `[server]` from its `/etc/caravel/config.toml`.

If you **install a host again** under the same name, let it join as before. As the name is taken, it waits
for you, also with the key: it might be someone else. `hosts approve web1` then puts it in the place of the old
one, and keeps the earlier reports. If you removed the old one first, it joins with the key as usual.

If you **copy the disk** of a host, the copy notices that it is on another machine, and asks to join by itself.
Some machines have no number of their own in their firmware, and cannot notice. Before you make an image of a
machine, delete `/var/lib/caravel/state/identity.json` there.

## Hosts that were off for a long time

The certificate of a host is valid for a year. The agent replaces it every month, so there is nothing to do for hosts
that are on now and then. If a host was off for more than about eleven months, its certificate may have expired, and the
server no longer accepts it. The status then says `unreachable`. Remove its identity and let it join again:

```sh
sudo rm /var/lib/caravel/state/identity.json
sudo caravel agent enroll caravel.example.org --psk-file /root/psk
```

As the server still knows the name, approve the host there. It keeps its earlier reports.

## Stop using the server on a host

Remove `[server]` and the lines below it from `/etc/caravel/config.toml`. The agent notices by itself, closes the
connection, and goes on applying the manifest. Then remove the host on the server with `hosts remove`.

## Limits for joining

These protect the server from strangers. You may meet them if many hosts join at the same time from behind one
address, such as a NAT router or a TCP load balancer:

- After 20 failed tries from one address in a minute, nobody can join from there for up to a minute. Each new host that
  has to wait for approval counts as a try. Hosts that join with the right key under a free name do not count.
- At most 100 hosts from one address, and 1000 in all, can wait for approval without the key.
- At most 100 connections from one address can be busy with joining at a time.

`enroll` prints an error then, and works again a minute later. Hosts that have joined are not affected, except that all of
them need a short time among those 100 connections when they connect.
