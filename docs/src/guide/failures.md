# Handling failures

The first resource that fails [stops the run](running-safely.md#failure-stops-the-run). `caravel.try` is for code that
has something to do before that, such as to leave a note, to start a service again or to send a message:

```lua
caravel.try{
  run = function()
    caravel.core.Exec{
      name = "prepare the disk",
      command = "/usr/local/sbin/prepare-disk",
      creates = "/srv/data/ready",
    }
    caravel.core.File{
      path = "/srv/data/www",
      ensure = "directory",
    }
  end,
  on_failure = function(failure)
    caravel.core.File{
      path = "/var/lib/setup-status.json",
      content = caravel.json.encode({ setup = "failed", reason = failure.message }),
    }
  end,
  always = function()
    caravel.core.Service{
      name = "monitoring",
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

## What happens

| What happens | Result |
|---|---|
| `run` succeeds | `always` runs, and the manifest goes on after the block |
| `run` fails | It stops at the failure. `on_failure` runs, then `always`. Then the run ends, and counts as failed |
| The same, with `go_on = true` | The manifest goes on after the block, and the run is no failure because of this |
| `on_failure` or `always` fails | The run ends as failed, also with `go_on`. The error has all failures, the first one first. `always` still runs after an `on_failure` that failed |
| A block in a block | The inner one is first. If the failure stays, the outer one sees it too |

The failure is printed when it happens, so what `on_failure` and `always` do comes after it:

```text
changed: File /etc/motd (created)
failed: Exec prepare the disk at init.cvl:4: command failed (exit status: 1): no such device
changed: File /var/lib/setup-status.json (created)
changed: Service monitoring (started)
4 resources: 3 changed, 1 failed in 210 ms
```

`run` really stops at the failure, also if the code there uses Luau's `pcall`. Nothing in it goes on with a resource that
is not there.

## The failure

| Field | Description |
|---|---|
| `failure.message` | What went wrong, as in the output. For a command, it has what the command printed |
| `failure.resource` | The resource that failed, such as `File /etc/motd`. `nil` if the code itself failed |
| `failure.at` | Where that is in the code, such as `init.cvl:12` |

An error in the code goes to `on_failure` too, such as reading a field of something that is `nil`. So does `error("...")`, with which
your code can give up by itself.

Secrets in these texts are replaced with `(secret)`. A text that had one still counts as a secret, so Caravel shows no diff of a file that has
it, and a resource of a module that does not take `sensitive` refuses it.

The message can have any text in it, such as what a server answered. Do not put it in a command, where the shell could run a part of it.
Give it to the command as a variable:

```lua
caravel.try{
  run = function()
    caravel.core.Mount{
      path = "/srv/data",
      source = "/dev/sdb1",
      type = "ext4",
    }
  end,
  on_failure = function(failure)
    caravel.core.Exec{
      command = 'logger -t setup "$REASON"',
      environment = { REASON = failure.message },
    }
  end,
}
```

## Going on after a failure

With `go_on = true`, a failure in `run` is handled, and the manifest goes on after the block:

```lua
caravel.try{
  run = function()
    caravel.core.Exec{
      name = "register with the asset database",
      command = "/usr/local/bin/register-asset",
      creates = "/var/lib/asset-id",
    }
  end,
  on_failure = function(failure)
    print(`not registered: {failure.message}`)
  end,
  go_on = true,
}
```

The run is then no failure: `caravel` exits with 0, and the status in the [report](../reference/report.md) is that of a run without it.
What failed stays visible. The resource is `failed` in the report, and `1 failed (handled)` is in the output, in `caravel agent status`, in
`caravel reports`, and on the server.

If only `always` is there, `go_on` works in the same way.

## `on_change` and `restart_if`

- With `go_on`, an [`on_change`](reacting.md#on_change) of something that changed before the failure runs at the end of the run, as always.
- Without, it is `skipped`, and the next run does it. This also goes for what `on_failure` and `always` declare, as the run ends after them. To
  restart a service there, call `web.restart()`.
- A `restart_if` or `reload_if` that the run did not get to is remembered for the next run, with `go_on` too.

## Mistakes in the code

`caravel validate` runs `run`, `on_failure` and `always`, so a mistake in `on_failure` is found before you need it. `caravel apply` does the same
[before its first change](running-safely.md#mistakes-are-found-before-the-first-change). If it finds one, the run ends there, and
`on_failure` does not run: nothing has been changed yet.

`error("...")` in `run` is not such a mistake. It is met in the run, where `on_failure` handles it. `caravel validate` fails because of it if there is no
`go_on`, as a run on that host would.

`on_failure` may declare what `run` declares as well, and a file in a folder that `run` purges. In that case, the next
run deletes the file again.

## What does not run them

- `caravel apply --check` runs `on_failure` only if something in `run` fails in the check itself.
- After Ctrl+C, a stop of the agent or a reboot, neither `on_failure` nor `always` runs. The next run starts from the beginning.
