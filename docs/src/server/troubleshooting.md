# When a host cannot connect

`caravel agent status` on the host says why it cannot reach the server, and `journalctl -u caravel-server`
on the server says who joined and what was refused.

| The host says | What to do |
|---|---|
| `Connection refused`, `No route to host`, or a timeout | Is the server running, and does a firewall block port 9140? |
| `the server has no certificate for this name` | Add the name to `names` in `server.toml`, and restart the server |
| `the server has another pre-shared key` | The key was changed. Get the new one with `caravel-server psk show` |
| `this is not the right server` | The key or fingerprint is of another server, or someone is in between |
| `is the clock of this host right?` | Set the clock. Certificates have a date |
| `too many tries from this address` | See [Limits for joining](hosts.md#limits-for-joining) |
| `removed this host` | Someone removed it. Let it join again |

The [command line of the server](../reference/server-cli.md) lists everything it can do.
