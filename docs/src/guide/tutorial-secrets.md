# Tutorial 3: Secrets

Sooner or later a file needs a password. Written in plain text, anyone who can read your
repository has it. In this tutorial you put an encrypted password in the project from
[Tutorial 2](tutorial-project.md), and Caravel decrypts it on the one host that needs it.

It takes about 15 minutes.

## How it works

Encryption here uses pairs of **keys**. The **public key** can only lock, so you may show
it to anyone. The **private key** unlocks, and never leaves the machine it was made on.

- You have a pair, so that you can edit secrets. You are an **admin** of the project, so yours opens every secret in it.
- Each host has a pair, so that it can read its own secrets and no others.

Normally you would edit on your own computer and apply on the host. To keep things simple,
do both on the same machine here, still as root, in `~/tutorial/tortuga`. Tutorials 5 and 7 do it the
normal way.

You and the host each need a key, and the project needs to know the public half of both. You begin with your own.

## Step 1: Your own key

The following command creates your key. It saves the private half to `~/.config/caravel/key.txt`, which is where Caravel looks for it whenever you work with secrets, and prints
the public half:

```sh
caravel secrets key create
```

```text
private key: /root/.config/caravel/key.txt (keep it safe)
public key:  age1...
```

In a real project, you would now keep a copy of this file somewhere safe, or add a second admin later on. If all of these keys are lost, nobody can edit the
secrets again.

Next, you tell the project about your key, which makes you an admin. The command takes a name and the public key that you just got. The name is only a label, so that
people can see whose key it is, and it has no other effect:

```sh
caravel secrets admin add blackbeard <public key>
```

```text
created secrets.toml, the list of who can read the secrets: it holds only public keys, and is safe to commit
added blackbeard to [admins] in secrets.toml
```

## Step 2: The host's key

The host gets its key from the same command, with the option `--host`. This time, the private half is saved to `/etc/caravel/key.txt`, where Caravel finds it when it applies a manifest.
That folder belongs to the system, so only root can do this:

```sh
caravel secrets key create --host
```

```text
private key: /etc/caravel/key.txt (keep it safe)
public key:  age1...
```

To add this key to the project, you also need the name of the host, which Caravel can tell you:

```sh
caravel facts network.hostname
```

Unlike your own name, the name of a host has a meaning: a host can read the secrets in `data/<hostname>.cvl`. So it is important that you add the key under the name that you
just found, together with the public key of the host:

```sh
caravel secrets host add <hostname> <public key>
```

```text
added web1 to [hosts] in secrets.toml
```

The host in this tutorial is called `web1`. Both public keys are now in `secrets.toml`, which you can look at:

```sh
cat secrets.toml
```

## Step 3: Write the secret

The password goes in `data/web1.cvl`, which belongs to the host `web1` because of its name. This command opens it in an editor:

```sh
EDITOR=nano caravel secrets edit data/web1.cvl
```

Make it look like this, then save and quit:

```lua,ignore
return {
  db_password = caravel.encrypt("pieces-of-eight"),
}
```

Caravel encrypts the password, and says which hosts can read it. As an admin you can always read it too, so that is not mentioned:

```text
saved data/web1.cvl
its secrets can be read by: web1
```

You did not have to say that `web1` may read this. The name of the file is enough: the secrets in `data/web1.cvl` are encrypted for the host that is called `web1` in
`secrets.toml`, and for the admins. To let other hosts read a file as well, you share it, as in the [Secrets](secrets.md) guide under [Access to secrets](secrets.md#access-to-secrets).

Look at what was saved with `cat data/web1.cvl`. The password is gone, and in its place is
`caravel.secret("...")` with a long string that only you and `web1` can open. At the top, Caravel added
`caravel.unlock{ ... }`, which it needs to open the secrets in this file, so it has to stay as it is.

To change the password later, run the same `edit` command: you will see the real value again.

All of this is only about secrets. A data file is ordinary code, and every host has the whole project, so any host can load any data file and use the values in it that are not
encrypted. Only the secrets need the right key. A file can also be [encrypted as a whole](secrets.md#encrypted-files), such as the key of a certificate, and the same rules say which hosts can open it.

## Step 4: Use it

Create a profile for the program that needs the password, `manifests/profile/app.cvl`:

```lua,ignore
-- manifests/profile/app.cvl
local hostdata = require("data/" .. facts.network.hostname)
hostdata.unseal()

caravel.core.File{
  path    = "/etc/hello-app.conf",
  content = `password = {hostdata.db_password}\n`,
  mode    = "0600",
}
```

- `require("data/" .. facts.network.hostname)` loads the data file named after this host.
- `hostdata.unseal()` opens the secrets in it, and from then on `hostdata.db_password` is an ordinary string. On a host that may not read them, the run stops here with an error. If you
  forget this line, `caravel lint` says so.
- `mode = "0600"` lets only the file's owner read it, which here is root.

Add it to the role, at the end of `manifests/role/web.cvl`:

```lua,ignore
require("manifests/profile/app")
```

Then preview and apply:

```sh
caravel apply manifests/role/web.cvl --check --diff
caravel apply manifests/role/web.cvl
```

```text
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/hello-app.conf (created)
```

There was no diff for this file: Caravel knows it holds a secret and does not show it. The
file itself has the real password, as the program reading it needs that:

```sh
cat /etc/hello-app.conf
```

```text
password = pieces-of-eight
```

## Step 5: What to commit

Commit everything in the project, also `data/web1.cvl` and `secrets.toml`. What is secret in them is encrypted.
The one thing that must never be in a repository is a `key.txt`.

```sh
git add .
git commit -m "Add the app and its password"
```

`caravel lint` reports a secret you forgot to encrypt, so run it before you commit. If the
project is in git, `caravel init --hook` makes git check for you.

## There is more

Here, one host reads one file. You can also share a file with several hosts, give all hosts a secret in `data/common.cvl`, or put hosts in groups with
**tags**, such as `web` for all web servers. [Tutorial 7](tutorial-shared-secrets.md) does that with several servers, and
the [Secrets](secrets.md) guide has all the ways, under [Access to secrets](secrets.md#access-to-secrets).

## What you learned

- Public keys go in `secrets.toml`; private keys stay where they were made.
- Everyone who needs access makes a key, and somebody adds the public half to the project.
- A data file named after a host can be read by that host, and by every admin.
- `caravel secrets edit` is how you add and change secrets.
- `unseal()` opens the secrets of a data file in a manifest. Everything else in the file can be used without it.
- Caravel hides decrypted values in its output.

Keep the machine. Next, [Tutorial 4](tutorial-agent.md) has the agent apply your code, so that you
need not do it yourself. [Tutorial 5](tutorial-servers.md) then takes this project to several servers.
[Secrets](secrets.md) has all the details.
