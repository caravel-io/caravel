# A run from start to end

**Learn:** [Your first manifest](first-manifest.md) · **Use:** [Running safely](running-safely.md), [Reacting to changes](reacting.md), [Handling failures](failures.md) · **Look up:** [`caravel apply`](../reference/cli.md#caravel-apply)

[The life of a resource](life-of-a-resource.md) follows one declaration. This page is about everything around it: what `caravel apply` does before the first resource and after the last one, and what is left when a run stops
halfway.

## The steps

```text
 1. find the project      Caravel.toml, and the manifest
 2. collect the facts
 3. say what begins       applying init.cvl on web1 (Debian 13, caravel 0.9.0)
                          then open the modules, which may have to be downloaded
 4. look ahead            run the whole manifest without touching the system       a mistake ends the run here
 5. run the manifest      each resource: check, apply, print a line                a failure ends the code here
 6. on_change             what was put off until the end, once each
 7. events                on_failure and always of Caravel.toml
 8. write it down         the report, and what the next run has to know
```

There is at most one run at a time on a machine. `caravel apply` takes a lock before it begins, and waits if another run has it. One may wait, and a third gets an error. `--check` takes no lock, as it changes nothing.

## Looking ahead

Your code runs twice. The first time, resources only check their parameters, and nobody looks at the system. That finds a mistake at the end of the manifest before the beginning has changed anything. Here, `ownre` is misspelled:

```lua,ignore
caravel.core.File{
  path    = "/opt/first",
  content = "1\n",
}

caravel.core.File{
  path  = "/opt/second",
  ownre = "anne",
}
```

```text
applying late.cvl on web1 (Debian 13, caravel 0.9.0)
failed: File /opt/second at late.cvl:6: unknown field `ownre`, expected one of `path`, `ensure`, ...
1 resource: 0 changed, 1 failed in 6 ms
```

`/opt/first` was not made, although it comes first.

**What it cannot know.** In the first pass, nothing is known about the system. If your code asks for `page.changed` or the `owner` of a file, it gets a value that stands in for the real one. Everything after that could
be different in the real run: a branch of an `if` may be the wrong one. So from then on, the first pass only takes mistakes seriously that are wrong in any case, such as a parameter that does not exist. The others
have to wait for the real run.

It follows that code with effects of its own would have them twice. Lua in Caravel has none: it cannot write files or start programs, apart from resources. `print` is silent in the first pass.

## Running the manifest

The second pass is the real one. Each declaration is done before the next line of your code runs, so the order is that of the file, and code can use what an earlier resource found:

```lua
local page = caravel.core.File{
  path    = "/opt/index.html",
  content = "Ahoy\n",
}

if page.changed then
  print("there is a new page")
end
```

After a failure, no other resource is declared. The code is stopped too, even inside `pcall`, which could otherwise hide the failure. Only [`caravel.try`](failures.md) can go on from there, and it is written for that.

## What is put off until the end

`on_change` does not act at once. The function goes in a queue, and the queue is worked through when your code has ended. If ten files of a web server change, it is reloaded once, when all ten are there:

```text
changed: File /opt/index.html (created)
changed:	true
changed: Exec echo the web server would be reloaded
```

A function in the queue can change something that has an `on_change` itself. That goes to the end of the queue. The same function can run again then, but it never sets off itself, so two resources cannot chase each other forever.

## When a run stops halfway

This is the case that is easy to get wrong. A file changes, then something else fails, and the reload in the queue is never reached:

```text
changed: File /opt/conf (created)
skipped: Exec echo reloading
failed: Exec false at fails.cvl:12: command failed (exit status: 1), without a message
```

You repair the manifest and run it again. Now the file is as declared, so nothing changes, and nothing would reload the service. It would go on with the old configuration for weeks.

So Caravel writes down what it still owes, in `/var/lib/caravel/state/owed.json`, and the next run does it:

```text
changed: Exec true
changed: Exec echo reloading
```

What is remembered is the **resource that changed**, not the function, as a function cannot be written to a file. The next run does whatever the `on_change` of this resource says by then. The same goes for `restart_if` and `reload_if`, in
`unsettled.json`, if the run did not get to the service.

## Stopping a run

After Ctrl+C, or `systemctl stop`, Caravel starts nothing new and stops the command that is running. Then the run ends as after a failure, with a report. There is one exception: a package manager may finish, as stopping it
halfway can damage its database. A second Ctrl+C stops that too. A connection over SSH that breaks counts as the first one and never as the second, as nobody asked for it.

## The report

Every step is in the [report](../reference/report.md), and the lines on the screen are made from the same entries. Before it is shown or written, all text goes through one place that replaces values of [secrets](secrets-protection.md) by `(secret)`.

If the host has joined a server, the run puts the report in a folder, and the agent sends it. So a run never waits for the network, and a report is not lost if the server is away.

## Why it is like this

**Why run the code twice, and not compile it to a list first?** With a list, all of it could be checked at once, and shown before it is applied. But then code could not use what a resource found, as in `if page.changed`. Puppet
does it that way, and decides from facts that it collected before. The price of our way is that the first pass has blind spots, as described above.

**Why stop at the first failure?** What comes next often depends on what failed. Ansible stops a host too, while Puppet goes on with all that does not depend on the failure, which takes the graph that Caravel does not have.

**What is weak about it?** There is no way back: a run that fails halfway leaves what it has done. Old versions of files are kept, and [`caravel history`](history.md) brings them back, but not packages or users. The next run goes on from where the
system is, which is the usual way out.

## Where to look in the code

| File | What is there |
|---|---|
| `src/engine/mod.rs` | `run_checked`, `precheck` and `carry_out`: the steps of this page |
| `src/engine/run.rs` | The state of a run, and the check and apply of each resource |
| `src/engine/reactions.rs` | The queue, and what is left for the next run |
| `src/engine/events.rs` | `[events]` of `Caravel.toml` |
| `src/state.rs` | Locks, and the files in `/var/lib/caravel/state` |
