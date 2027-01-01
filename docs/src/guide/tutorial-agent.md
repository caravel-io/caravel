# Tutorial 4: The agent

Until now, you ran `caravel apply` yourself. In this tutorial you set up the **agent**, which
applies your code again and again. You will break something and watch it come back, and then
change a machine by committing to git.

It takes about 15 minutes. You need nothing from the other tutorials. If you did follow them, the same
machine will do: this one leaves your project alone.

## Before you start

Use a machine you can throw away, as in [Tutorial 1](tutorial.md#before-you-start). A
[container](installation.md#in-a-container-for-practice) will do. All commands here are for root.

You need a text editor and git. On Debian or Ubuntu:

```sh
apt update
apt install -y nano git
```

## Step 1: Write a manifest

The agent needs something to apply. Make a folder for your code:

```sh
mkdir /opt/my-config
cd /opt/my-config
```

Create `init.cvl` in it. This sets the text that people see when they log in:

```lua
caravel.core.File{
  path    = "/etc/motd",
  content = "Welcome aboard " .. facts.network.hostname .. ". Caravel keeps it shipshape.\n",
}
```

See what it would do, without changing anything:

```sh
caravel apply . --check
```

```text
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
would change: File /etc/motd (content)
1 resource: 1 would change in 2 ms
```

It says `(created)` if your machine has no such file yet.

## Step 2: Install the agent

```sh
caravel agent install
```

```text
created /etc/caravel/config.toml
the agent is running, as caravel-agent.service
```

The agent is now a service that also starts when the machine does. It has nothing to do yet, as
you have not told it what to apply. That goes in the file it created, `/etc/caravel/config.toml`.

The agent runs as root and does whatever your code says, so whoever can change the code can do anything on this machine. Here, only root can write to `/opt/my-config`. [Running safely](running-safely.md#code-that-runs-as-root) says more about it.

## Step 3: Tell it what to apply

Set the manifest that this machine applies:

```sh
caravel config set manifest /opt/my-config/init.cvl
```

```text
changed /etc/caravel/config.toml
```

That puts the line `manifest = "/opt/my-config/init.cvl"` in the file. `caravel config edit` opens the whole
file in your editor, with an explanation of each setting.

Have the agent do one run now, so that you see if it works:

```sh
caravel agent once
cat /etc/motd
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/motd (content)
1 resource: 1 changed in 2 ms
Welcome aboard web1. Caravel keeps it shipshape.
```

And ask how it is doing:

```sh
caravel agent status
```

```text
running since 09:12 UTC, version 0.9.0
manifest: /opt/my-config/init.cvl
last run: 09:14 UTC, 1 changed
next run: 09:42 UTC, then 30 min after each run
```

## Step 4: Break something

Half an hour is long for a tutorial. Set it to a minute:

```sh
caravel config set interval 1m
```

The agent notices this by itself. Now undo Caravel's work, as a hurried colleague might:

```sh
echo "Mary was here" > /etc/motd
```

Wait a minute, and look again:

```sh
cat /etc/motd
```

```text
Welcome aboard web1. Caravel keeps it shipshape.
```

The agent put it back. Its log says so too:

```sh
journalctl -u caravel-agent -n 5 -o cat
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/motd (content)
1 resource: 1 changed in 3 ms
```

## Step 5: Pause it

Sometimes you want to try something by hand, without the agent undoing it. Pause it, and say why:

```sh
caravel agent pause --for 1h "trying another text"
echo "Gone ashore" > /etc/motd
caravel agent once
cat /etc/motd
```

```text
paused until 10:20 UTC: trying another text
paused until 10:20 UTC: trying another text
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
would change: File /etc/motd (content)
1 resource: 1 would change in 2 ms
Gone ashore
```

A paused agent still checks the machine, but changes nothing. Let it work again:

```sh
caravel agent resume
```

Without this command, it would do so by itself after the hour.

## Step 6: Get the code from git

One machine can read its code from a folder. For more than one, keep the code in git, and every
machine gets it from there.

Here you use a repository on this machine, so that you need no account anywhere. You can just as
easily use the URL of one on a server, such as `https://github.com/example/my-config`: any address
that `git clone` takes will do.

Put your code in git:

```sh
cd /opt/my-config
git init -b main
git config user.name "Me"
git config user.email "me@example.org"
git add .
git commit -m "Say hello"
```

Now tell the agent where the repository is:

```sh
caravel config set source.git /opt/my-config
```

```text
changed /etc/caravel/config.toml
warning: manifest must be a path in the repository, without a / in front
```

The warning is right. The agent now gets its code from the repository, but `manifest` is still the path on this machine from
step 3. From now on, it is a path in the repository:

```sh
caravel config set manifest init.cvl
```

If the agent had begun a run between these two commands, that run would have failed with the same message, and the next one would be
fine. To avoid that on a real host, set both in one command: `caravel config set source.git /opt/my-config manifest init.cvl`.

The settings in `/etc/caravel/config.toml` are now these, between the explanations:

```toml
manifest = "init.cvl"
interval = "1m"

[source]
git = "/opt/my-config"
```

Change the text in `init.cvl`, for example to `"Ahoy from git, "`:

```lua
caravel.core.File{
  path    = "/etc/motd",
  content = "Ahoy from git, " .. facts.network.hostname .. ".\n",
}
```

The agent does not see that yet, as it only uses what is committed. Commit it:

```sh
git commit -a -m "Greet from git"
```

Within a minute, the machine follows:

```sh
cat /etc/motd
caravel agent status
```

```text
Ahoy from git, web1.
running since 09:12 UTC, version 0.9.0
manifest: init.cvl
source: /opt/my-config, main (3f1c2ab)
last run: 09:31 UTC, 1 changed
next run: 09:32 UTC, then 60 s after each run
```

On real servers, `source.git` is the address of your git server, such as `https://github.com/example/my-config`, and everything else
works as it does here. When you push a commit, each server with this setting applies it on its next run. [Tutorial 5](tutorial-servers.md)
sets that up.

## Step 7: Make a mistake

Now see what the agent does with a mistake. Misspell `content` in `init.cvl` as `contnet`, and commit it:

```sh
git commit -a -m "Oops"
caravel agent once
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
failed: File /etc/motd at init.cvl:1: unknown field `contnet`, expected one of ...
1 resource: 0 changed, 1 failed in 3 ms
```

The run stops there, and the file stays as it was. `caravel agent status` shows that the last run
failed. To see why a run of the agent failed, `caravel reports` lists the last runs, and `caravel reports <id>` shows what one of them did.

Revert the commit, and the next run works again:

```sh
git revert --no-edit HEAD
caravel agent once
```

`caravel lint` finds mistakes like this before you commit.
[`caravel init`](projects.md) can have git or your CI run it for you.

## Clean up

If you follow the tutorials in order, keep the machine: [Tutorial 5](tutorial-servers.md) begins with the
project that is on it. Otherwise delete it, or remove the agent:

```sh
systemctl disable --now caravel-agent
```

## What you learned

- `caravel agent install` sets up the agent, and `/etc/caravel/config.toml` tells it what to apply.
- `caravel agent once` does a run now, and `caravel agent status` says how it is doing.
- The agent undoes changes made by hand. Change the code instead, or pause the agent.
- With a `[source]`, a machine follows a branch in git.

Next, in [Tutorial 5](tutorial-servers.md), several servers follow one repository. It carries on from the
project of [Tutorial 2](tutorial-project.md). [Running as an agent](agent.md) has the details of what you
did here.
