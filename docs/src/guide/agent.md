# Running as an agent

> **Not built yet.** `caravel apply` runs once, when you ask it to.

The agent will run on each host and apply your code on a schedule, so that changes made
by hand are put right. It will read its settings from a configuration file, by default
`/etc/caravel/agent.toml`, and could fetch code from a directory or a Git repository.

Until then, let Caravel schedule itself. This applies a project every 30 minutes and keeps the
latest [report](../reference/report.md):

```lua
caravel.core.Timer{
  name = "caravel-apply",
  command = "/usr/local/bin/caravel apply /srv/my-config --report /var/log/caravel.json",
  schedule = "*:0/30",
}
```

`journalctl -u caravel-apply` shows what each run printed. The timer never starts a second run
while one is going, but nothing stops you from running `caravel apply` by hand at the same
time, so take care not to.
