# Commands on hosts

`caravel-server command run` runs a command as root on the hosts that you name, and shows what became of it:

```sh
sudo caravel-server command run 'systemctl is-active nginx' --hosts web1
```

```text
web1  ok  active
1 of 1 host answered in 138 ms
```

It is for what is done once: looking at something on all hosts, restarting a service, installing an urgent update. What a host should always be
like belongs in its [manifest](../guide/agent.md).

## Choose the hosts for a command

`--hosts` takes names with commas in between, and `*` for any characters. `--hosts '*'` is every host that has joined. Put a `*` in quotes, as the
shell would otherwise look for files. The hosts are shown before anything happens:

```sh
sudo caravel-server command run 'df -h /var | tail -1' --hosts 'web*,db1'
```

```text
This runs as root on:
  db1
  web1
  web2  (offline)
Run it on these 3 hosts? [y/N] y
db1   ok  /dev/sda2   200G  164G   37G  82% /var
web1  ok  /dev/sda2    40G   11G   30G  27% /var
web2  offline  waits until 14:20
2 of 3 hosts answered in 204 ms; the ID of the command is 3f1c2ab8
```

`--yes` skips the question. A script has to have it, as there is nobody to ask, unless it names a single host in full.

The command waits for hosts that are offline, for 10 minutes or as long as `--wait 2d` says, up to 7 days. It never runs there after that.
Look later at how it went, with the ID:

```sh
sudo caravel-server command show 3f1c2ab8
```

## How a command runs

`/bin/sh` runs it in `/`, with a small, clean environment: `PATH`, `HOME`, `LANG` and `LC_ALL`, as for
[`Exec`](../reference/exec.md). There is no terminal and nothing to read on standard input, so a program that asks a question gets no answer. Most have an option for that, such as `apt-get -y`.

With `-`, the command is read from standard input. So a script can run on the hosts without being copied there first:

```sh
sudo caravel-server command run - --hosts 'web*' --yes < check.sh
```

A command may run for 5 minutes. `--timeout 2h` allows more, up to a day. After that, it and all that it started is stopped: first with SIGTERM, and 2 seconds
later with SIGKILL. A process that has left the process group, as `setsid` does, gets no
signal. It ends when it next prints something, as nobody reads its output any more, and otherwise goes on. What a command leaves in the background when it ends by itself goes on, and its output is thrown away.

A command can restart, upgrade or stop the agent, and restart the server. Its result still arrives, once the agent and the server run again. After a command that restarts
the machine the result is `unknown`, as below. To avoid that, let the machine restart a little later:

```sh
sudo caravel-server command run 'shutdown -r +1' --hosts web1
```

## Output of a command

The output is shown below the name of the host when the host is done. With `--stream` it is shown while it comes, from all hosts mixed, with the name of the host in
front of each line:

```sh
sudo caravel-server command run 'apt-get -y upgrade' --hosts 'web*' --stream --timeout 1h
```

`--output json` prints one report at the end, for scripts. Together with `--stream`, the lines go to standard error, and the report to
standard output:

```sh
sudo caravel-server command run 'uname -r' --hosts '*' --yes --output json |
  jq -r '.hosts[] | [.host, .state, .stdout] | @tsv'
```

Of each host, the first 1 MB of standard output and of standard error is kept, and it says how much is missing. Control characters are written out,
such as `\u{1b}`, so that no output can change your terminal.

Ctrl+C ends watching, and not the command. It says which ID the command has.

## Results and exit status

| State | Meaning |
|---|---|
| `ok` | It ended with status 0 |
| `failed 3` | It ended with this status. A command that a signal ended has 128 and the number of the signal |
| `timed out` | It ran for longer than `--timeout`, and was stopped |
| `refused` | The host did not start it, and says why |
| `canceled` | Somebody canceled it, or the access token or account that it came with was removed |
| `expired` | The host was not back in time. It did not run |
| `unknown` | The host got it, or may have got it, and nobody knows what became of it |
| `waiting`, `running` | Not over yet |

A command never runs twice on a host because something broke. The server never sends one again if it may have arrived. So if the connection or the host fails at the wrong moment, the result is `unknown`: look at the
host, and decide whether to run the command again.

The exit status of `command run` is that of all hosts together:

| Status | Meaning |
|---|---|
| 0 | It succeeded on all hosts |
| 1 | The command was not sent, such as for a name that does not exist |
| 2 | A mistake in the options |
| 3 | On at least one host it failed, timed out, was refused or was canceled |
| 4 | None failed, but there is no result from all: some are offline, or `unknown` |
| 5 | The command was sent, or may have been, but how it went cannot be shown, such as when the connection to the server broke. Look at `command list` before you send it again |
| 130 | Ctrl+C while it was watching |

`command show` and `command list` have status 0 whatever became of the command.

## List and cancel commands

```sh
sudo caravel-server command list
sudo caravel-server command show 3f1c2ab8
sudo caravel-server command cancel 3f1c2ab8
```

The beginning of an ID is enough. After `cancel`, the command does not start where it waits, and is stopped where it runs. A host that is offline stops it when it is back.

The results stay for good, and the output for 90 days, as long as all of it together is less than 1 GB. `caravel-server audit` shows who ran what:

```text
2026-12-29 14:10  blackbeard, command line: run command web1, 3f1c2ab8: systemctl is-active nginx
```

Each host writes the same to the journal of its agent before the command starts, which `journalctl -u caravel-agent` shows. It keeps the command itself in a
file for root for 90 days, in `/var/lib/caravel/state/commands`.

## Passwords in commands

A command that holds a password can be seen in more places than you may think. So:

```sh
sudo caravel-server command run - --hosts db1 --sensitive < change-password.sh
```

- `--sensitive` keeps the text of the command out of the audit log, the journals and all lists, which then say `(sensitive)`. The server deletes the text once all hosts are
  done. The file on the host still has it. **The output is kept as usual**, so do not print the password.
- `-` keeps it out of the history of your shell, the log of `sudo`, and the list of processes on the server.
- On the hosts, other users cannot see the command in the list of processes. But they can see **the programs that it starts, with their arguments**: `mysql -psecret` shows its password to every user of the
  host while it runs. Let the program read it from a file or from standard input.
- Without `--sensitive`, the text is in the journal of the host. Members of the groups `systemd-journal`, `adm` and `wheel` can read that too.
- Do not send a password to a pattern such as `'web*'`. Every host that joined under such a name gets it.

Commands that hold a pre-shared key, an access token of Caravel, an age key or a private key are refused.

## Run commands from your own computer

You need an access token that may run commands. It belongs to the account of an admin. Make it [in the web GUI](access.md#access-tokens) or on the server, and say on which hosts it may do so:

```sh
sudo caravel-server tokens add laptop --user blackbeard --command 'web*,db1'
```

Save it on your computer, as described in [Checking code for all hosts](validate.md). Then, in a project whose `Caravel.toml` has the [`[server]`](validate.md):

```sh
caravel command run 'uptime' --hosts 'web*'
```

Elsewhere, name the server with `--server caravel.example.org`.

The options and the output are the same, and there are `caravel command list`, `caravel command show ID` and `caravel command cancel ID`. A pattern only finds hosts that the token may use, and the lists only show commands that
were sent with this token.

**Whoever has the token is root on these hosts.** So it works for 30 days, unless you say otherwise with `--for`. Removing it also cancels the commands that came with
it, where they wait and where they run:

```sh
sudo caravel-server tokens remove laptop --user blackbeard
```

## Run commands in the web GUI

Everybody with the role `admin` can run commands on all hosts, on the page [Commands](web.md#commands) of the web GUI. There is no way to limit that to some hosts: use an access token for people who need commands on some hosts only.

When an account is removed, loses the role `admin`, or gets its password reset, its commands are canceled where they wait, and stopped where they run. For somebody who signs in through a [provider](oidc.md), the server asks there regularly whether they still have the role: see the [Sign in with OpenID Connect](oidc.md) page, under [How long a session lasts](oidc.md#how-long-a-session-lasts). Signing out changes nothing about a command.

## Turn commands off

A host that has joined takes commands. To change that for a host, on the host itself:

```sh
sudo caravel config set server.orchestration false
```

This works at once, and the server cannot change it. The host then refuses commands, and still sends its reports. If its `config.toml` has a mistake, it refuses them too. What runs already goes on.

To turn it off for all hosts, put this in `/etc/caravel/server.toml`, above the first line in square brackets, and restart the service. Commands that wait are canceled:

```toml
orchestration = false
```

A [paused](../guide/agent.md) agent does take commands, as they are often needed right then.

## Limits of commands

| What | Limit |
|---|---|
| Text of a command | 64 KB |
| Running at once on a host | 8. More are refused |
| Waiting or running at once on the server | 100, and 10 for each access token |
| Output that is kept | 1 MB of each stream for each host, and 100 MB for each command. Of further hosts, only the first 4 KB |

Caravel does not run commands over SSH. A host that has not joined cannot get any.
