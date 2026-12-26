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

## Failure stops the run

At the first resource that fails, Caravel stops. Nothing after it runs, and queued
`on_change` functions are skipped. Changes already made stay made. Fix the cause and
apply again: the finished steps are left alone. `caravel` exits with 1, so scripts and cron
notice. [When something goes wrong](troubleshooting.md) explains common errors.

One catch: if a run fails after changing a configuration file, the next run sees no
change and will not reload the service. Reload it yourself.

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
