# Running as an agent

> **Not built yet.** `caravel apply` runs once, when you ask it to.

The agent will run on each host and apply your code on a schedule, so that changes made
by hand are put right. It will read its settings from a configuration file, by default
`/etc/caravel/agent.toml`, and could fetch code from a directory or a Git repository.

Until then, you can run `caravel apply` from cron or a systemd timer.
