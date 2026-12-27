# Running safely

## Look before you leap

```sh
caravel apply ./my-config --check --diff
```

Check mode changes nothing. Guard commands and custom fact programs still run, so write
them to only read. If something a step needs is missing, such as a parent directory or a
package, check mode reports "would change" when an earlier step would change and so may
supply it, and fails otherwise. It cannot be certain that step will.

`apply --check` succeeds whether or not something would change. A script that needs to
know can read `status` in the [report](../reference/report.md): `unchanged` or
`would_change`.

## See everything

A run only lists what changed. `--verbose`, or `-v`, also lists what is already as declared,
and the file and line where each resource is declared. With `--check` that is an audit of the
host, changing nothing:

```sh
sudo caravel apply ./my-config --check --verbose
```

```text
unchanged: Package nginx at init.cvl:3
would change: File /etc/nginx/nginx.conf (mode 0600 -> 0644) at init.cvl:5
2 resources: 1 unchanged, 1 would change
```

For a program, `--output json` prints the [report](../reference/report.md) instead. It always
has every resource, and nothing else is printed to standard output:

```sh
sudo caravel apply ./my-config --check --output json | jq .summary
```

### Searching the output

Every line about a resource starts with its status, then its type and name, so `grep` finds
what you need:

```sh
sudo caravel apply ./my-config | grep '^failed'
sudo caravel apply ./my-config --verbose | grep 'Package nginx'
sudo caravel apply ./my-config --check | grep 'Service'
```

Failures are in standard output with the rest, so a log made with `> run.log` has the whole
run. Warnings go to standard error.

On a terminal, lines have colours, and long names and lists are shortened to fit 120 characters.
In a pipe or a file there are no colours and nothing is shortened. To never have colours, use
`--no-color` or set the variable `NO_COLOR`.

## Failure stops the run

At the first resource that fails, Caravel stops. Nothing after it runs, and queued
`on_change` functions are skipped. Changes already made stay made. Fix the cause and
apply again: the finished steps are left alone. `caravel` exits with 1, so scripts
notice. [When something goes wrong](troubleshooting.md) explains common errors.

A service that still had to be reloaded [is reloaded by the next run](reacting.md#good-to-know).

## Stopping a run

Press Ctrl+C. Caravel starts nothing new, stops the command that is running, and still writes the
report. If a package is being installed or removed, it waits for that first, as stopping `apt` or
`dnf` halfway can damage the system's list of packages. Pressing Ctrl+C again stops that too.

Losing the connection to the server does the same as pressing Ctrl+C once. To have a run go on
without you, start it with `nohup`, or in `tmux` or `screen`.

## Two runs at once

Only one run can change a system at a time. Another waits for it, and says so. If one is waiting
already, a third is refused. `--check` changes nothing, so it does not wait.

## Keep a record

```sh
sudo caravel apply ./my-config --report run.json
```

The [report](../reference/report.md) lists every declaration, what changed and why
anything failed, along with the host's facts. It is readable only by you.

## Secrets

Keep secrets encrypted in your code: see [Data and secrets](secrets.md). Caravel masks
decrypted values in its output and reports. For secrets that come from elsewhere:

- set `sensitive = true` on the `File`, `FileLine`, `Exec` or `PackageRepo`, which hides diffs,
  commands and output;
- pass secrets to commands through `environment`, not in `command`;
- never put them in facts.

## Running as root

A manifest run with `sudo` can do anything root can. Read code before applying it, and
treat the repository it comes from as carefully as root access to every host.
