# Tutorial 3: Keeping a secret

Sooner or later a file needs a password. Written in plain text, anyone who can read your
repository has it. In this tutorial you put an encrypted password in the project from
[Tutorial 2](tutorial-project.md), and Caravel decrypts it on the one host that needs it.

It takes about 15 minutes.

## How it works

Encryption here uses pairs of **keys**. The **public key** can only lock, so you may show
it to anyone. The **private key** unlocks, and never leaves the machine it was made on.

- You have a pair, so that you can edit secrets. You are an **admin**.
- Each host has a pair, so that it can read its own secrets and no others.

Normally you would edit on your own computer and apply on the host. To keep things simple,
do both on the same machine here, still as root, in `~/tutorial/tortuga`. Tutorials 5 and 7 do it the
normal way.

## Step 1: Make your key

Use your own name in place of `anne`:

```sh
caravel secrets init --name anne
```

```text
private key: /root/.config/caravel/key.txt (keep it safe)
added "anne" to [secrets.admins] in /root/tutorial/tortuga/Caravel.toml
```

For real use, **back this file up** somewhere safe, or add a second admin. If every admin
key is lost, nobody can edit the secrets again.

## Step 2: Make the host's key

`init` sets up secrets in a project: it made your key, and added you as the first admin. Everyone else, person or host, makes a key
with `caravel secrets key create`, and an admin adds it to the project. So the host takes two steps, of which this is the first:

```sh
caravel secrets key create --host
```

```text
private key: /etc/caravel/key.txt (keep it safe)
public key:  age1...
```

`--host` makes the key of the machine itself, which only root can do. Now find the host's name:

```sh
caravel facts network.hostname
```

The second step is to add the host to the project. This tutorial's host is called `web1`: use your host's name everywhere
you see that, and paste your own public key. Answer `y`:

```sh
caravel secrets host add web1 age1...
```

```text
There is no secret for web1 yet. It will be able to read those that you add, with this public key:
  age1...
Continue? [y/N] y
added web1 to [secrets.hosts] in Caravel.toml
```

Look at the end of `Caravel.toml`. Both public keys are there, yours under `[secrets.admins]` and the host's
under `[secrets.hosts]`:

```sh
cat Caravel.toml
```

## Step 3: Write the secret

`data/web1.cvl` belongs to the host `web1`, because of its name. Open it with:

```sh
EDITOR=nano caravel secrets edit data/web1.cvl
```

Make it look like this, then save and quit:

```lua,ignore
return {
  db_password = caravel.encrypt("pieces-of-eight"),
}
```

Caravel now shows who will be able to read the file, and asks. Check the names and answer
`y`:

```text
data/web1.cvl                  + anne  + web1

These public keys will be able to read what is marked +:
  anne         age1...
  web1         age1...
Continue? [y/N] y
updated secrets.lock
saved data/web1.cvl
its secrets can be read by: anne, web1
```

Look at what was saved with `cat data/web1.cvl`. The password is gone, and in its place is
`caravel.secret("...")` with a long string that only you and `web1` can open. To change it
later, run the same `edit` command: you will see the real value again.

## Step 4: Use it

Create a profile for the program that needs the password, `manifests/profile/app.cvl`:

```lua,ignore
-- manifests/profile/app.cvl
local hostdata = require("data/" .. facts.network.hostname)

caravel.core.File{
  path    = "/etc/hello-app.conf",
  content = `password = {hostdata.db_password}\n`,
  mode    = "0600",
}
```

- `require("data/" .. facts.network.hostname)` loads the data file named after this host.
- In the code, `hostdata.db_password` is an ordinary string.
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
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.7.0)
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

Commit everything in the project, including `Caravel.toml`, `data/web1.cvl` and
`secrets.lock`, the file where Caravel keeps track of who can read what. **Never** commit a
`key.txt`.

```sh
git add .
git commit -m "Add the app and its password"
```

`caravel validate` reports a secret you forgot to encrypt, so run it before you commit. If the
project is in git, `caravel init --hook` makes git check for you.

## What you learned

- Public keys go in `Caravel.toml`; private keys stay where they were made.
- A data file named after a host can be read by that host and the admins.
- `caravel secrets edit` is how you add and change secrets.
- Caravel hides decrypted values in its output.

Keep the machine. Next, [Tutorial 4](tutorial-agent.md) has the agent apply your code, so that you
need not do it yourself. [Tutorial 5](tutorial-servers.md) then takes this project to several servers.
[Data and secrets](secrets.md) has all the details.
