# Tutorial 3: Keeping a secret

Sooner or later a file needs a password. Written in plain text, anyone who can read your
repository has it. In this tutorial you put an encrypted password in the project from
[Tutorial 2](tutorial-project.md), and Caravel decrypts it on the one host that needs it.

It takes about 15 minutes.

## How it works

Encryption here uses pairs of **keys**. The **public key** can only lock, so you may show
it to anyone. The **private key** unlocks, and never leaves the machine it was made on.

- You have a pair, so that you can edit secrets. Yours will be a **global** key, which opens every secret of the project.
- Each host has a pair, so that it can read its own secrets and no others.

Normally you would edit on your own computer and apply on the host. To keep things simple,
do both on the same machine here, still as root, in `~/tutorial/tortuga`. Tutorials 5 and 7 do it the
normal way.

Giving a key access always takes the same three steps: **make** the key, **add** its public half to the project, and
**apply** that. You do them for yourself first, and then for the host.

## Step 1: Your own key

**Make it:**

```sh
caravel secrets key create
```

```text
private key: /root/.config/caravel/key.txt (keep it safe)
public key:  age1...
```

For real use, **back this file up** somewhere safe, or add a second global key. If all of them are lost, nobody can edit the
secrets again.

**Add it.** Use your own name in place of `anne`, and paste your own public key:

```sh
caravel secrets global add anne age1...
```

```text
added anne to [secrets.global] in Caravel.toml
Not applied yet: `caravel secrets rekey` does that
```

**Apply it.** `Caravel.toml` says who should be able to read the secrets, and this makes it so. Answer `y`:

```sh
caravel secrets rekey
```

```text
anne is new in [secrets.global], and will be able to read everything: age1...

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

## Step 2: The host's key

The same three steps. **Make it.** `--host` makes the key of the machine itself, which only root can do:

```sh
caravel secrets key create --host
```

```text
private key: /etc/caravel/key.txt (keep it safe)
public key:  age1...
```

Find the host's name:

```sh
caravel facts network.hostname
```

**Add it.** This tutorial's host is called `web1`: use your host's name everywhere you see that, and paste the public key that you just
got:

```sh
caravel secrets host add web1 age1...
```

**Apply it,** and answer `y`:

```sh
caravel secrets rekey
```

```text
web1 is new in [secrets.hosts]: age1...

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

Look at `Caravel.toml`. Both public keys are there, yours under `[secrets.global]` and the host's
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

Caravel encrypts the password, and says who can read it:

```text
saved data/web1.cvl
its secrets can be read by: anne
Not applied yet: `caravel secrets rekey` lets these read it too: web1
```

A new file is only for you at first. Only `rekey` gives access to anyone, so apply it, and answer `y`:

```sh
caravel secrets rekey
```

```text
data/web1.cvl                  + web1  (already: anne)

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

You need this for each new file, but not when you change a password in it later.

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

Commit everything in the project, including `Caravel.toml`, `data/web1.cvl` and
`secrets.lock`. That one has the keys that open the files with secrets, encrypted for you and for `web1`, so do not lose it.
**Never** commit a `key.txt`.

```sh
git add .
git commit -m "Add the app and its password"
```

`caravel lint` reports a secret you forgot to encrypt, so run it before you commit. If the
project is in git, `caravel init --hook` makes git check for you.

## What you learned

- Public keys go in `Caravel.toml`; private keys stay where they were made.
- Make a key, add it, and apply it with `caravel secrets rekey`: that is how everyone gets access.
- A data file named after a host can be read by that host, and by whoever has a global key.
- `caravel secrets edit` is how you add and change secrets.
- Caravel hides decrypted values in its output.

Keep the machine. Next, [Tutorial 4](tutorial-agent.md) has the agent apply your code, so that you
need not do it yourself. [Tutorial 5](tutorial-servers.md) then takes this project to several servers.
[Data and secrets](secrets.md) has all the details.
