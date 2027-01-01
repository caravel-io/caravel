# How the agent works

**Learn:** [Tutorial 4](tutorial-agent.md) · **Use:** [Running as an agent](agent.md) · **Look up:** [`caravel agent`](../reference/cli.md#caravel-agent), [settings](../reference/config-toml.md)

The agent is the same program as `caravel apply`. This page is about what it adds: a clock, the newest code, and a memory.

## Three processes

```text
 systemd
   |
   +-- caravel agent run          keeps time, and does nothing else
         |
         +-- caravel agent once      one run; ends after it
         |
         +-- caravel agent connect   the connection to a Caravel server, if there is one
```

`agent run` never applies anything. When a run is due, it starts `caravel agent once`, waits for it to end, and begins to count again. You can start the same `agent once` by hand.

Why a process for each run, and not a function call?

- **A run that crashes does not take the agent along.** The next one begins as if nothing had happened.
- **Memory is given back.** A program that runs for months and evaluates code twice an hour grows, if only a little each time. One that ends cannot.
- **A new version counts at once.** After an upgrade of the package, the next run is the new program. `agent run` itself notices too that its file was replaced, as the inode is another one, and replaces itself by the new version
  with `exec`. Nobody has to restart the service.

`agent connect` is apart for the same reason the other way around: a slow or broken network must not hold up a run, and a long run must not end the connection.

## When does it run?

The first run begins when the agent starts. The next one is due 30 minutes after that run has **ended**, or after your `interval`. So a run that takes 40 minutes does not overlap with the next one, and there is always time between
two of them.

It looks at the settings every 5 seconds while it waits. If you set a shorter `interval`, that counts right away.

If you are in the middle of `caravel apply` when a run is due, the agent skips its turn, and says so in the journal. It does not wait, as its run would follow yours immediately and do the same once more.

## One run

```text
 take the lock
 read /etc/caravel/config.toml      a mistake: failed, with a report
 paused?                            then only check
 get the code                       from git, or the path in the settings
 apply it                           the same as `caravel apply`
 write the report
```

The settings are read after the lock is taken. If the agent waited for another run that changed the settings, it uses the new ones.

There is a report in every case, also if the settings have a mistake or git does not answer. A host that silently does nothing is the worst kind of failure, as nobody looks for it.

## The code from git

With a `[source]`, each run asks git which commit the branch has now. A new one is downloaded to a folder that is named after the commit, in `/var/lib/caravel/project`. When it is complete, the old folder is deleted. So a
download that broke off never looks like code.

What if that does not work? There are three cases, and they are treated differently on purpose:

| What happened | What the agent does | The run counts as |
|---|---|---|
| Git cannot be reached | Applies the last code again | Good, with a note in `caravel agent status` |
| Git answers and refuses, such as a key that was removed | Applies the last code again | **Failed**, with the reason |
| The branch is gone | Applies nothing | **Failed** |

In the first case, the network is down, and that passes. Somebody who changes a file by hand in the meantime is still corrected. In the second one, it never passes by itself. The host would stay on old code forever, and everything
would look fine. In the third one, somebody deleted the branch, and nobody can tell which code they want now.

## What it remembers

It keeps everything in files in `/var/lib/caravel`, not in memory, so a restart loses nothing:

| File | What is in it |
|---|---|
| `report.json` | The report of the last run |
| `project/` | The code from git |
| `state/last-run.json` | The short version of it, for `caravel agent status` |
| `state/agent.json` | The process, its version, and when the next run is due |
| `state/run.lock` | Who is running now |
| `state/owed.json`, `state/unsettled.json` | What [a run that stopped halfway](how-a-run-works.md#when-a-run-stops-halfway) still has to do |
| `state/reports/`, `state/history/` | Earlier reports, and old versions of files |
| `outbox/` | Reports that the server did not get yet |

`caravel agent status` only reads these files and does not talk to the agent. That is why it also works when the agent is not running, which is when you need it most.

## Whom it trusts

The agent runs as root and does what the code says. So whoever can change the code, the settings or the program is root on this host. It therefore refuses:

- a `caravel` that another user could replace, when you install the agent
- a `config.toml` that another user can change
- a manifest, and files that it uses, that every user can change

The same is true for the repository: **whoever can push to the branch is root on every host that follows it.** Caravel does not check signatures of commits. Protect the branch where the repository is.

## Why it is like this

**Why does each host fetch the code, and nothing pushes it?** Hosts need no open port that way, and one that was off for a week catches up by itself. The price is that a change takes up to `interval` to arrive. `caravel agent once` does it now,
and with a server, [a command](../server/commands.md) does it on many hosts.

**Why not a timer of systemd in place of `agent run`?** It would work for the runs: you can do that with [`caravel agent once`](agent.md#without-systemd). But the connection to a server needs a process that stays, and the agent also runs where there is no systemd.

**What is weak about it?** All hosts ask git by themselves. If hundreds are started at the same moment, all of them ask at once. There is no random delay at the moment.

## Where to look in the code

| File | What is there |
|---|---|
| `src/agent.rs` | The clock: when a run is due, and how it is started |
| `src/agent/once.rs` | One run: the settings, the code, the report |
| `src/agent/memory.rs` | What it remembers, and `caravel agent status` |
| `src/module/git.rs` | Git, and how "refused" and "not reached" are told apart |
| `src/uplink/` | The connection to a server |
