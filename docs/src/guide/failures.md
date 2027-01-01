# Handling failures

The first resource that fails [stops the run](running-safely.md#a-failure-stops-the-run). There are two ways to do something after that, such
as to leave a note, to start a service again or to send a message:

- `caravel.try` in a manifest, for a part of the code that needs something of its own.
- `[events]` in `Caravel.toml`, for [every manifest of a project](#events-for-all-manifests-of-a-project).

## `caravel.try`

```lua
caravel.try{
  run        = function()
    caravel.core.Exec{
      name    = "prepare the disk",
      command = "/usr/local/sbin/prepare-disk",
      creates = "/srv/data/ready",
    }
    caravel.core.File{
      path   = "/srv/data/www",
      ensure = "directory",
    }
  end,
  on_failure = function(failure)
    caravel.core.File{
      path    = "/var/lib/setup-status.json",
      content = caravel.json.encode({
        setup  = "failed",
        reason = failure.message,
      }),
    }
  end,
  always     = function()
    caravel.core.Service{
      name   = "monitoring",
      ensure = "running",
    }
  end,
}
```

| Parameter | Type | Description |
|---|---|---|
| `run` | function | What to do. It is required |
| `on_failure` | function | What to do if `run` fails. It gets the failure |
| `always` | function | What to do at the end, whether or not `run` or `on_failure` fail |
| `go_on` | boolean | Whether the manifest goes on after a failure in `run`. The default is `false` |

At least one of `on_failure` and `always` is needed. If you know Ansible: this is a `block` with `rescue` and `always`, with
one difference. In Caravel, the run still ends as failed after an `on_failure`, unless you set `go_on`.

### Order of `run`, `on_failure` and `always`

| What happens | Result |
|---|---|
| `run` succeeds | `always` runs, and the manifest goes on after the block |
| `run` fails | It stops at the failure. `on_failure` runs, then `always`. Then the run ends, and counts as failed |
| The same, with `go_on = true` | The manifest goes on after the block, and the run is no failure because of this |
| `on_failure` or `always` fails | The run ends as failed, also with `go_on`. The error has all failures, the first one first. `always` still runs after an `on_failure` that failed |
| A block in a block | The inner one handles the failure first. Unless it has `go_on`, the outer one gets the failure too |

The failure is printed when it happens, so what `on_failure` and `always` do comes after it:

```text
failed: Exec prepare the disk at init.cvl:3: command failed (exit status: 1): no such device
changed: File /var/lib/setup-status.json (created)
changed: Service monitoring (started)
3 resources: 2 changed, 1 failed in 210 ms
```

`run` always ends at the failure, even if the code in it uses Luau's `pcall`. So no later line counts on a resource that
is not there.

### What is known about a failure

| Field | Description |
|---|---|
| `failure.message` | What went wrong, as in the output. For a command, it has what the command printed |
| `failure.resource` | The resource that failed, such as `File /etc/motd`. `nil` if the code itself failed, so write `failure.resource or "the code"` in a text |
| `failure.at` | Where that is in the code, such as `init.cvl:12` |

An error in the code goes to `on_failure` too, such as reading a field of something that is `nil`. So does `error("...")`, with which
your code can give up by itself.

Secrets in these texts are replaced with `(secret)`. A text that had one still counts as a secret, so Caravel shows no diff of a file that has
it, and a resource of a module that does not take `sensitive` refuses it.

The message can have any text in it, such as what a server answered. Do not put it in a command, where the shell could run a part of it.
Give it to the command as a variable:

```lua
caravel.try{
  run        = function()
    caravel.core.Mount{
      path   = "/srv/data",
      source = "/dev/sdb1",
      type   = "ext4",
    }
  end,
  on_failure = function(failure)
    caravel.core.Exec{
      command     = 'logger -t setup "$REASON"',
      environment = {
        REASON = failure.message,
      },
    }
  end,
}
```

### Continue after a failure with `go_on`

With `go_on = true`, a failure in `run` is handled, and the manifest goes on after the block:

```lua
caravel.try{
  run        = function()
    caravel.core.Exec{
      name    = "register with the asset database",
      command = "/usr/local/bin/register-asset",
      creates = "/var/lib/asset-id",
    }
  end,
  on_failure = function(failure)
    print(`not registered: {failure.message}`)
  end,
  go_on      = true,
}
```

The run is then no failure: `caravel` exits with 0, and the status in the [report](../reference/report.md) is that of a run without it.
What failed stays visible. The resource is `failed` in the report, and `1 failed (handled)` is in the output, in `caravel agent status`, in
`caravel reports`, and on the server.

If only `always` is there, `go_on` works in the same way.

### `on_change` and `restart_if`

- With `go_on`, an [`on_change`](reacting.md#on_change) of something that changed before the failure runs at the end of the run, as always.
- Without, it is `skipped`, and the next run does it. This also goes for what `on_failure` and `always` declare, as the run ends after them. To
  restart a service there, call `web.restart()`.
- A `restart_if` or `reload_if` that the run did not get to is remembered for the next run, with `go_on` too.

### Mistakes in the code

`caravel lint` runs `run`, `on_failure` and `always`, and `on_failure` also with a failure that has no `resource`. So a mistake in `on_failure` is found before you need it. `caravel apply` does the same
[before its first change](running-safely.md#mistakes-are-found-before-the-first-change). If it finds one, the run ends there, and
`on_failure` of the block does not run: nothing has been changed yet. The manifests in `[events]` still run.

`error("...")` in `run` is not such a mistake. It only happens in the real run, and `on_failure` handles it there. `caravel lint` says nothing about it.
`caravel validate` fails because of it if there is no `go_on`, as the real run would.

`on_failure` may declare what `run` declares as well, and a file in a folder that `run` purges. In that case, the next
run deletes the file again.

### What does not run `on_failure` and `always`

- `caravel apply --check` runs `on_failure` only if something in `run` fails in the check itself.
- After Ctrl+C, a stop of the agent or a reboot, neither `on_failure` nor `always` runs. The next run starts from the beginning.

## `[events]` for all manifests of a project

`[events]` in `Caravel.toml` lists manifests that run after another one, whichever manifest of the project that is:

```toml
[events]
on_failure = ["manifests/handle_fail.cvl"]
always = ["manifests/send_report.cvl", "manifests/do_thing.cvl"]
```

Each key takes a list of paths, which start at the base of the project. These are ordinary manifests. In them, `caravel.failure` is
[the failure](#what-is-known-about-a-failure), or `nil` if nothing failed:

```lua
-- manifests/send_report.cvl
local failure = caravel.failure

caravel.core.File{
  path    = "/var/lib/node_exporter/caravel.prom",
  content = `caravel_failed {if failure then 1 else 0}\n`,
}

if failure then
  caravel.core.Exec{
    name        = "tell the admins",
    command     = 'printf "%s\n" "$REASON" | mail -s "Caravel failed on $HOST" root',
    environment = {
      HOST = facts.network.hostname,
      REASON = failure.message,
    },
  }
end
```

They run with `caravel apply` and with the [agent](agent.md) alike, at the end of the same run. What they do is in the same report, where
`file` says which manifest a resource is from.

- Each begins with a new Lua. It does not see the variables of the manifest before it, and a file that both `require` runs again.
- What their resources queue with `on_change` runs at the end of each.
- If one fails, the others still run. The run has then failed, even if all went well before. The error has all failures, the first one first.
- They cannot turn a failure into a success.
- `caravel.failure` is also `nil` in all other manifests, as nothing has failed before those. So a profile that is used in both can look at it. In
  `on_failure` of a `caravel.try`, use the argument instead.

They also run if the manifest does not exist, or if there is a mistake in it, even one that is found
[before the first change](running-safely.md#mistakes-are-found-before-the-first-change). They do not run:

- for `caravel apply -e`, as that is not a manifest of the project,
- if Caravel cannot read the project, such as with a mistake in `Caravel.toml` or a module that cannot be downloaded,
- after Ctrl+C, or when the agent is stopped.

With `--check`, these manifests are only checked too: `always` each time, and `on_failure` only if something fails in the check itself.

`caravel lint` checks each of them with and without a failure, and `caravel validate` does so for every host. If a manifest in the list does not
exist, `lint` says so, and a run fails before it changes anything.

`[events]` in the `Caravel.toml` of a [module](modules.md) has no effect on the projects that use the module. What
runs on your hosts is only decided in your project.

## Order of `caravel.try` and `[events]`

| | `caravel.try` | `[events]` |
|---|---|---|
| Where | In a manifest, or in a resource of a module | In `Caravel.toml` |
| For | The code in `run` | Every manifest of the project |
| Gets the failure as | The argument of `on_failure` | `caravel.failure`, also in `always` |
| Can go on after a failure | Yes, with `go_on = true` | No |

| Step | If `run` in a `caravel.try` fails | If it fails, with `go_on = true` |
|---|---|---|
| 1 | `on_failure` of the block runs | `on_failure` of the block runs |
| 2 | `always` of the block runs | `always` of the block runs |
| 3 | The rest of the manifest does not run | The rest of the manifest runs |
| 4 | What is queued by `on_change` is left to the next run | What is queued by `on_change` runs |
| 5 | `on_failure` in `[events]` runs | `on_failure` in `[events]` does not run, as the failure was dealt with |
| 6 | `always` in `[events]` runs, and gets the failure | `always` in `[events]` runs, and `caravel.failure` is `nil` |

If both send a message, you get two for the same failure. To get one, send it from `[events]` only, and use `caravel.try` for what has to be done on
the host. If a block has to send a message of its own, give it `go_on = true`, if the rest of the manifest can do without what failed.
In the same way, `always` should not send a message about a failure that `on_failure` has already sent one about.
