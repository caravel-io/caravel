# Your code runs twice

You have a manifest with 200 lines. It installs a package, writes four files, and restarts a database. On line 200, somebody wrote `ownre` in place of `owner`.

It is best to hear about that before the database is restarted, and not after it. If a manifest were a list of resources, Caravel could check the whole list before it begins. But a manifest is a program in Lua, with loops and functions, and nobody knows
which resources it declares until it has run. That is why Caravel runs it twice: first as a rehearsal that changes nothing, and then for real.

## The first run finds mistakes in the code

Here are two files. The second one has the mistake:

```lua,ignore
caravel.core.File{
  path    = "/opt/first",
  content = "1\n",
}

caravel.core.File{
  path  = "/opt/second",
  ownre = "blackbeard",
}
```

```text
applying late.cvl on web1 (Debian 13, caravel 0.9.0)
failed: File /opt/second at late.cvl:6: unknown field `ownre`, expected one of `path`, `ensure`, ...
1 resource: 0 changed, 1 failed in 6 ms
```

`/opt/first` does not exist, although it comes first. This message comes from the rehearsal, so the real run never began.

In the rehearsal, your code runs from the first line to the last, with the facts of this host. Each resource checks its parameters, and nobody looks at the system. `print` says nothing. That takes a few milliseconds. In the code, it is an ordinary run with another purpose:

```rust
// src/engine/mod.rs
    let trial = Options {
        purpose: Purpose::Precheck,
        state_dir: None,
        ..options.clone()
    };
```

There is no second interpreter and no list of rules to keep up to date. What the rehearsal finds is what the real run would have found, only earlier.

## Values that are not known in the first run

Your code can ask what a resource found:

```lua
local page = caravel.core.File{
  path    = "/opt/index.html",
  content = "Ahoy\n",
}

if page.changed then
  print("there is a new page")
end
```

In the rehearsal, nobody looked at the file, so nobody knows `page.changed`. Caravel has to answer something, or the rehearsal would be over on this line. So it gives a value that stands in: `false` for `changed`, and the text `(unknown)` for an
owner that nobody has read.

From here on, the rehearsal may take a turn that the real run does not take. If something fails now, is it the fault of your code, or of the made-up value? Caravel tells the two apart by the **type of the error**:

- A parameter that does not exist is wrong whatever the values are. That still ends the run.
- Anything else could come from a stand-in. Once your code has used one, such a mistake is ignored, and the real run decides.

So the rehearsal misses a mistake now and then, which the real run still finds. In return, it never stops a run that would have worked.

## An `on_change` that did not run

The rehearsal finds mistakes in the code, but it cannot know that a mirror is down. So a run can still stop halfway, before the services are reloaded.

This manifest reloads a service when its configuration changes:

```lua
local reload = caravel.core.Exec{
  command   = "echo reloading",
  on_demand = true,
}

caravel.core.File{
  path      = "/opt/conf",
  content   = "new\n",
  on_change = reload.run,
}

caravel.core.Exec{
  command = "false",
}
```

`on_change` waits for the end of the run, so that ten changed files mean one reload and not ten. But this run has no end, as `false` fails:

```text
changed: File /opt/conf (created)
skipped: Exec echo reloading
failed: Exec false at fails.cvl:12: command failed (exit status: 1), without a message
4 resources: 1 unchanged, 1 changed, 1 failed, 1 skipped in 9 ms
```

In the next run, the file is as declared, so it does not change, and nothing would call the reload. The service would go on with its old configuration. To prevent that, Caravel wrote down which resource still has an `on_change` to run, in
`/var/lib/caravel/state/owed.json`. The long text stands for the resource, and the other one is where it was declared:

```text
{
  "48d7…": "fails.cvl:6"
}
```

Say you repair the manifest by changing the last command to `true`, and run it again:

```text
changed: Exec true
changed: Exec echo reloading
4 resources: 2 unchanged, 2 changed in 8 ms
```

The file did not change in this run, and the reload came anyway, as it was still owed.

What is written down is not the function, as a function in Lua cannot be put in a file. It is the **resource that changed**. The next run does whatever the `on_change` of that resource says by then. So if you repaired the reload
itself in the meantime, the repaired one runs. For `restart_if` and `reload_if`, Caravel does the same in `unsettled.json`.

## The whole run

```text
 1. find the project      Caravel.toml, and the manifest
 2. collect the facts
 3. say what begins       applying init.cvl on web1 (Debian 13, caravel 0.9.0)
                          then open the modules, which may have to be downloaded
 4. the rehearsal         a mistake ends the run here
 5. the real run          each resource: check, apply, print a line; a failure ends the code here
 6. on_change             what was put off until the end, once each
 7. events                on_failure and always of Caravel.toml
 8. write it down         the report, and what is owed
```

[The life of a resource](life-of-a-resource.md) is about step 5, for one resource.

## Why not make a list after all?

Caravel could run the code once, collect all resources in a list, and then check, sort and apply that. Everything would be known before the first change. But the code would be over by then, and `if page.changed then` would have nothing to ask. Here it is
ordinary code, and it works, as the file was written one line before. The rehearsal gives back most of what the list would have given.

## Where to look in the code

| File | What is there |
|---|---|
| `src/engine/mod.rs` | `precheck`, and `carry_out`, which does both runs |
| `src/engine/failure.rs` | Which mistakes count although a value was made up |
| `src/engine/reactions.rs` | The queue of `on_change`, and what is owed |
| `src/state.rs` | The files in `/var/lib/caravel/state` |
