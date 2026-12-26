# Running as an agent

> **Not built yet.** `caravel apply` runs once, when you ask it to.

The agent will run on each host and apply your code on a schedule, so that changes made
by hand are put right. It will read its settings from a configuration file, by default
`/etc/caravel/agent.toml`, and could fetch code from a directory or a Git repository.

Until then, you can let cron run `caravel apply`. This file, `/etc/cron.d/caravel`, applies
a project every 30 minutes and keeps the latest [report](../reference/report.md):

```text
*/30 * * * * root /usr/local/bin/caravel apply /srv/my-config --report /var/log/caravel.json
```

Nothing stops two runs from overlapping yet, so leave plenty of time between them.
