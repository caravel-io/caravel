# Connection problems of hosts

`caravel agent status` on the host says why it cannot reach the server, and `journalctl -u caravel-server`
on the server says who joined and what was refused. On the host, the connection is a process of its own, `caravel agent connect`, which the agent starts by itself. What it says is in
`journalctl -u caravel-agent`.

| The host says | What to do |
|---|---|
| `Connection refused`, `No route to host`, or a timeout | Is the server running, and does a firewall block port 9140? |
| `the server has no certificate for this name` | Add the name to `names` in `server.toml`, and restart the server |
| `the server has another pre-shared key` | The key was changed. Get the new one with `caravel-server psk show` |
| `this is not the right server` | The key or fingerprint is of another server, or someone is in between |
| `is the clock of this host right?` | Set the clock. Certificates have a date |
| `too many tries from this address` | See the [Adding and removing hosts](hosts.md) page, under [Limits for joining](hosts.md#limits-for-joining) |
| `the open connection breaks again and again` | Something between the host and the server ends connections after a short time, such as a firewall. Allow connections to port 9140 that last. Reports arrive all the same |
| `the agent does not run as root` | Root let the host join, so only an agent of root can use the connection. Start it with `sudo caravel agent install`, or `sudo caravel agent run` without systemd |
| `another machine uses the identity of this host` | One of the two has a copied disk. Delete `/var/lib/caravel/state/identity.json` there, and let it join again |
| `removed this host` | Someone removed it. Let it join again |

The [command line of the server](../reference/server-cli.md) lists everything it can do.
