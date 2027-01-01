# Settings of a machine

What is different on each machine, such as the manifest that its agent applies, is in `/etc/caravel/config.toml`. The agent and `caravel apply` use the same file. It may be missing, and so may every
setting in it.

```toml
manifest = "manifests/role/web.cvl"
interval = "30m"

[source]
git = "https://github.com/example/my-config"
```

What is for one run only, such as `--check`, is an option of the command. There are no environment variables for settings.

## Change a setting

| Command | What it does |
|---|---|
| `sudo caravel config set interval 10m` | Sets one setting, or several: `set KEY VALUE KEY VALUE` |
| `sudo caravel config unset interval` | Takes a setting out, so that its default applies |
| `sudo caravel config edit` | Opens the file in your editor, and checks it when you save |

A setting in a section has the name of the section in front, such as `source.git` for `git` in `[source]`. `unset source` takes out the whole section.

None of these leaves a mistake in the file: a wrong name or value is refused, and the file stays as it was. Your comments stay too. You can also change the file with any editor, or with a `File` in a
manifest.

The agent reads the file again before every run, so you need not restart it. If there is a mistake in it, nothing is applied, and `caravel agent status` says what is wrong.

The file must belong to root, and nobody else may be able to write to it or its folder, as it says what runs as root.

## List of settings by task

The [reference](../reference/config-toml.md) has every setting with its type and default.

| To do this | Set |
|---|---|
| Choose what the agent applies | `manifest`, a path on this machine, or one in the repository if there is a `[source]` |
| Get the code from git | `source.git`, and `source.branch` if it is not `main`. See the [Running as an agent](agent.md) guide, under [Get the code from git](agent.md#get-the-code-from-git) |
| Have the agent run more or less often | `interval`, such as `10m` or `2h`. The default is `30m` |
| Report to a [Caravel server](../server/introduction.md) | `server.host`, and `server.port` if it is not 9140. [Joining](../server/hosts.md) sets both |
| Refuse commands from the server | `server.orchestration`, to `false`. See the [Commands on hosts](../server/commands.md) page, under [Turn commands off](../server/commands.md#turn-commands-off) |
| Keep the list of installed packages from the server | `server.package_info`, to `false`. See the [Hosts, reports and packages](../server/viewing.md) page, under [List installed packages](../server/viewing.md#list-installed-packages) |
| Keep old versions of files for longer, or not at all | `history.age` and `history.size`. See [File history and undo](history.md) |
| Keep more or fewer reports of earlier runs | `reports.age` and `reports.count`. See the [Running safely](running-safely.md) guide, under [Reports of earlier runs](running-safely.md#reports-of-earlier-runs) |
| Allow a command to print more than 1 GB, or less | `max_output`, such as `100MB` |
| Keep files of Caravel in other places | `facts_dir` for [custom facts](facts.md#custom-facts), `key_file` for the key of the host for [secrets](secrets.md), `cache_dir` for modules that were downloaded, and `state_dir` for what Caravel remembers |

If you set `manifest` and `source.git` in one command, there is no moment in which they do not fit together:

```sh
sudo caravel config set source.git https://github.com/example/my-config \
  manifest manifests/role/web.cvl
```

`max_output` counts for everything that Caravel runs: each `Exec`, guards, package managers and git. What a command prints is in a file in `/tmp` until it ends, so one that never stops printing could
fill the disk. The file has no name, so other users cannot open it. A command that prints more is stopped, and the resource fails.

## Use another settings file

`--config` names another file, for every command. That is for trying settings without changing those of the machine:

```sh
sudo caravel --config /root/try.toml agent once --check
```
