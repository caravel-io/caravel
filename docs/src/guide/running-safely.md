# Running safely

To practice finding mistakes before they reach a server, follow the tutorials [Checking on your computer](tutorial-checking.md)
and [Checking every change with GitHub Actions](tutorial-ci.md).

## Preview changes with `--check` and `--diff`

```sh
caravel apply ./my-config --check --diff
```

Check mode changes nothing. Guard commands and custom fact programs still run, so write
them to only read. That also means that check mode does not protect you from code you do not
trust: whoever wrote it can run commands as you, so read such code before you run it. If something a step needs is missing, such as a parent directory or a
package, check mode reports "would change" when an earlier step would change and so may
supply it, and fails otherwise. Whether that step really brings what is missing is only known in a real run.

Any earlier step that would change counts, as Caravel does not know what a package or a command brings along. On a new host,
where the first steps all would change, check mode therefore does not notice that nothing declares a folder, or that the name of a package is
misspelled. The first real run does. On a host where nothing earlier would change, check mode notices too.

Code can also use a value that only a real run knows, such as the `mode` of a file that an earlier step creates. Text then reads as `(unknown)`, and what is declared
with it is not looked at:

```text
would change: File /etc/motd (depends on an earlier change)
```

A number reads as `nil`, so code that calculates with it can stop the check. The message then says that this may be the only reason.

`--diff` does not show files that only some users can read, as a diff often ends up in a log. The
old text could hold a password, even if the new one does not.

`apply --check` succeeds whether or not something would change. A script that needs to
know can read `status` in the [report](../reference/report.md): `unchanged` or
`would_change`. With `jq`, for example in a job that looks for servers that differ from the code:

```sh
sudo caravel apply ./my-config --check --output json | jq -r .status
```

```text
would_change
```

## Code on the command line

`-e`, or `--execute`, takes code instead of the path of a manifest. That is for a single change, for trying a resource,
and for looking something up:

```sh
sudo caravel apply -e 'caravel.core.Package{ name = "htop" }'
sudo caravel apply --check --diff -e 'caravel.core.File{
  path    = "/etc/motd",
  content = "Ahoy!\n",
}'
caravel apply -e 'print(facts.network.hostname)'
```

Put the code in single quotes, so that the shell does not change it. The other options, such as `--check` and
`--report`, work as they do for a manifest. Messages and the report call the code `-e`, so `-e:2` is its second line.

If the folder you are in belongs to a [project](projects.md), at any depth, the code is run as a part of it: it can use the
modules of the project and `require` its files, and relative paths start at the base of the project. Otherwise there is
no project, and relative paths start at the folder you are in.

Do not write a secret in this code. The shell keeps commands in its history, and while Caravel runs, every user of the machine
can see them in the list of processes.

Nothing remembers this code. If the agent manages the same thing, its next run puts back what its manifest says.

## Show unchanged resources with `--verbose`

A run begins with a line that says what it does, where, and with which version of Caravel. It comes before anything that can
take long, such as downloading modules:

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
```

With `--check`, that is `checking` instead of `applying`.

After that, a run only lists what changed. `--verbose`, or `-v`, also lists what is already as declared,
and the file and line where each resource is declared. With `--check` that is an audit of the
host, changing nothing:

```sh
sudo caravel apply ./my-config --check --verbose
```

```text
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
unchanged: Package nginx at init.cvl:3
would change: File /etc/nginx/nginx.conf (mode 0600 -> 0644) at init.cvl:5
2 resources: 1 unchanged, 1 would change
```

For a program, `--output json` prints the [report](../reference/report.md) instead. It always
has every resource, and nothing else is printed to standard output:

```sh
sudo caravel apply ./my-config --check --output json | jq .summary
```

### Search the output

Every line about a resource starts with its status, then its type and name, so `grep` finds
what you need:

```sh
sudo caravel apply ./my-config | grep '^failed'
sudo caravel apply ./my-config --verbose | grep 'Package nginx'
sudo caravel apply ./my-config --check | grep 'Service'
```

Failures are in standard output with the rest, so a log made with `> run.log` has the whole
run. Warnings go to standard error.

On a terminal, lines have colors: green for what changed, blue for all that `--check` shows, red for failures and yellow for
warnings. Long names and lists are shortened there to fit 120 characters.
In a pipe or a file there are no colors and nothing is shortened. To never have colors, use
`--no-color` or set the variable `NO_COLOR`.

## Root and sudo

Caravel needs root for nearly everything that it manages. Run it with `sudo` rather than as root, as each person then logs in as
themselves. The [report](../reference/report.md) has their name in `run_by`. The agent runs as root.

Without `sudo`, a run can do what the user can, such as setting up files in their own home. Anything else fails with the message of
the system, such as `Permission denied`.

Whoever may run `sudo caravel apply` with a manifest of their choice, or with `-e`, can do anything as root, since a manifest can
run any command. To let people only apply what others have reviewed, give them the right to exactly one command, with a project that only
root can change:

```lua
caravel.core.File{
  path     = "/etc/sudoers.d/apply",
  content  = "%web-admins ALL=(root) /usr/local/bin/caravel apply /etc/caravel/site\n",
  mode     = "0440",
  validate = "visudo -cf %s",
}
```

The path in the rule must be that of the program, which `command -v caravel` prints. The install script puts it in `/usr/local/bin`, and the packages in `/usr/bin`. If the group may use other options too, such as
`--check`, add a line for each command.

## Undo a change

Caravel keeps the old version of each file that it replaces or deletes. See
[File history and undo](history.md).

## Mistakes are found before the first change

Before it changes anything, `caravel apply` goes through the whole manifest without looking at the system, as
`caravel lint` does. A misspelled parameter, a wrong value or an undefined variable near the end of a manifest
therefore stops the run before its first resource, and not halfway.

This cannot find everything. What a resource is like is not known yet, so once the code uses a property such as
`conf.changed` or `package.version`, only mistakes that do not depend on it count. A package that does not exist or a command that
fails shows only when its turn comes.

## A failure stops the run

At the first resource that fails, Caravel stops. Nothing after it runs, and queued
`on_change` functions are skipped. Changes already made stay made. Fix the cause and
apply again: the finished steps are left alone. `caravel` exits with 1, so scripts
notice. Catching a failure with Luau's `pcall` does not help: the run stops all the same. To do something after a failure, or to
go on, use [`caravel.try`](failures.md). [Troubleshooting](troubleshooting.md) explains common errors.

A service that still had to be reloaded [is reloaded by the next run](reacting.md#details-of-on_change).

## Stopping a run

Press Ctrl+C. Caravel starts nothing new, stops the command that is running, and still writes the
report. If a package is being installed or removed, it waits for that first, as stopping `apt` or
`dnf` halfway can damage the system's list of packages. Pressing Ctrl+C again stops that too.

Losing the connection to the server does the same as pressing Ctrl+C once. To have a run go on
without you, start it with `nohup`, or in `tmux` or `screen`.

## Two runs at the same time

Only one run can change a system at a time. Another waits for it, and says so. If one is waiting
already, a third is refused. `--check` changes nothing, so it does not wait.

## Run reports

```sh
sudo caravel apply ./my-config --report run.json
```

The [report](../reference/report.md) lists every declaration, what changed and why
anything failed, along with the host's facts, such as its serial number and network addresses. It
is readable only by you. Keep it that way if you send it somewhere. If the run could not begin, for example because there is
no such manifest, the file says so in `error`, and lists no resources.

### Reports of earlier runs

Every run that may change something also leaves its report on the machine, those of the agent and those that someone
starts by hand:

```sh
sudo caravel reports
```

```text
2026-12-28 14:32 UTC  9b1d5c02  1 changed     root        /var/lib/caravel/project/3f1c2ab9.../manifests/role/web.cvl (3f1c2ab9)
2026-12-28 14:05 UTC  5e0a77d1  failed        blackbeard  /home/blackbeard/my-config/init.cvl
2026-12-28 14:02 UTC  c4470f3e  unchanged     root        /var/lib/caravel/project/3f1c2ab9.../manifests/role/web.cvl (3f1c2ab9)
```

Each line has the time, the start of the ID of the run, how it ended, who ran it, and the manifest. The last part is the git
commit, if the agent took the code from git. To see what one run did, give its ID, or the start of it:

```sh
sudo caravel reports 9b1d5c02
```

`--output json` prints the whole report, with the resources that did not change and the facts of that moment. For the list, it prints what
the lines have, and the counts. The ID is also the `run` of an old version of a file in
[`caravel history --output json`](history.md), so you can go from a file to the run that replaced it.

Runs with `--check` are not kept, and neither are those of `caravel apply` that could not begin. Those of the agent are kept even if
they could not begin, or only checked because the agent is paused.

The reports are in `/var/lib/caravel/state/reports`, and only root can read them. If you run Caravel without root, yours are in your
own [`state_dir`](../reference/config-toml.md). They hold what any report holds, so no content of files and no decrypted
secrets, but commands and error messages. By default they are kept for 90 days, and at most 5000 of them, which takes about 50 MB for a
host with a few hundred resources. To change that:

```sh
sudo caravel config set reports.age 30d
sudo caravel config set reports.count 1000
```

`reports.count 0` keeps none, and the next run deletes those that are there.

## Secrets in the output

Keep secrets encrypted in your code: see [Secrets](secrets.md). Caravel masks
decrypted values in its output and reports. For secrets that come from elsewhere:

- set `sensitive = true` on the `File`, `FileLine`, `Exec` or `PackageRepo`, which hides diffs,
  commands and output;
- pass secrets to commands through `environment`, not in `command`;
- never put them in facts.

## Code that runs as root

A manifest run with `sudo` can do anything root can. Read code before applying it, and
treat the repository it comes from as carefully as root access to every host.

- **Only root should be able to change the code on a server.** Whoever can write to a folder with
  manifests is root at the next run. `caravel agent install` refuses a program or settings that
  another user can change, and the agent refuses a manifest that every user can change. Nobody checks whether a single other user can write to the manifest.
- **Do not trust what others can choose.** A fact can come from the network, such as
  `facts.network.domain`, and the output of a command can hold anything. In the `command` of an
  `Exec`, the shell would run it. Pass it through `environment` instead, and write `"$NAME"`.
- **A new `owner` also changes who can write to the file.** The old owner may have let others write to it, so
  unless you set `mode`, the group and others lose that right.
- **Declare files of other users last.** Someone who can write to a folder can put a link where your
  manifest expects a file. Caravel refuses to follow it, and [stops](#a-failure-stops-the-run). So
  declare what is in home folders, and other places where users can write, after what must be right.

It does not matter how you become root. Caravel looks for programs such as `systemctl` and `git`
only in the standard folders, never in your own `PATH`, and what commands create gets the umask
`022`.

Text from files, commands and names is shown without its control characters: they are written out,
as in `\u{1b}`, so that they cannot change what your terminal shows.
