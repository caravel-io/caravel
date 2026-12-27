# Data and secrets

New to this? [Tutorial 3](tutorial-secrets.md) encrypts a password step by step.

## Data is just Lua

There is no separate data language or lookup hierarchy. Put values in a file that returns
a table, and `require` it. Facts choose which file a host gets:

```lua,ignore
-- data/common.cvl
return { ntp_server = "pool.ntp.org" }
```

```lua,ignore
-- init.cvl
local common = require("data/common")
local data = require("data/" .. facts.network.hostname)
```

## Encrypting values

A data file can hold encrypted values next to plain ones:

```lua,ignore
-- data/web1.cvl
return {
  port = 8080,
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24..."),
}
```

In a manifest they are ordinary strings:

```lua,ignore
local data = require("data/web1")
caravel.core.File{
  path = "/etc/app.conf",
  content = `password={data.db_password}\n`,
}
```

Every person and every host has its own [age](https://age-encryption.org) key. A secret
file can be opened by the hosts it belongs to and by the **admins**. Private keys never
leave the machine they were made on.

Each value is encrypted directly to the public keys of its readers, together with the name
of the file it belongs to. A secret copied into another host's file is refused.

## Who can read what

| File | Who can read it |
|---|---|
| `data/<host>.cvl` | that host |
| anything under `data/<host>/` | that host |
| a file listed in `[secrets.shared]` | the hosts listed |

Admins can read all of them. A file with secrets that matches none of these is an error.
`<host>` is the host's short name, as in `facts.network.hostname`.

```toml
# Caravel.toml
[secrets.admins]
lucas = "age1..."

[secrets.hosts]
web1 = "age1..."
db1 = "age1..."

[secrets.shared]
"data/smtp.cvl" = ["web1", "db1"]
"data/web.cvl" = ["web*"]
"data/common.cvl" = ["*"]
```

In a shared list, `*` stands for any text: `"web*"` is every host in `[secrets.hosts]` whose name
starts with `web`, and `"*"` is every host. A host you add later that matches can read the file
too, once you have run `caravel secrets sync`, so keep in such a file only what all of them need.
Every value is encrypted for each host separately, so with hundreds of hosts it gets long.

Public keys are not secret; commit them. **`Caravel.toml` alone decides who can read what**,
so review changes to it with care: a new line under `[secrets.admins]` can open every secret.

Caravel also keeps `secrets.lock`, a note of who each file was last encrypted for, so that it
can tell what is out of date. Commit it too, and do not edit it.

## Setting up

In your project, on your own computer:

```sh
caravel init my-config
cd my-config
caravel secrets init --name lucas
```

That makes your key, in `~/.config/caravel/key.txt`, and lists you as an admin. **Back the
key up, or add a second admin.** If every admin key is lost, nobody can edit the secrets.

On each host, make its key and copy the public key it prints:

```sh
sudo caravel secrets keygen      # writes /etc/caravel/key.txt
```

Add it to `[secrets.hosts]` under the host's short name.

To keep a host's key elsewhere, set `key_file` in its [settings](../reference/config-toml.md) first.

## Encrypting what you have written

Write secrets in any editor, wrapped in `caravel.encrypt("...")`:

```lua,ignore
return {
  port = 8080,
  db_password = caravel.encrypt("hunter2222"),
}
```

Then encrypt every value that is waiting, in the whole project or only in the files you name:

```sh
caravel secrets encrypt
caravel secrets encrypt data/web1.cvl
```

Each becomes `caravel.secret("...")`. If any of them cannot be encrypted, nothing is changed.

Until you run it, the values are in plain text in your project. To have git refuse a commit
that holds one, run this once in each clone of the repository:

```sh
caravel init --hook
```

It adds a pre-commit hook that checks syntax and secrets, without running your code.
`git commit --no-verify` skips it, so [check in CI](projects.md#checking-every-change) too.

## Editing

To see or change values that are already encrypted, or to never have them in plain text in the
project at all, use:

```sh
caravel secrets edit data/web1.cvl
```

Your editor opens with the values decrypted. Wrap anything you want encrypted in
`caravel.encrypt("...")`:

```lua,ignore
return {
  port = 8080,
  db_password = caravel.encrypt("hunter2222"),
}
```

When you save and close it, those become `caravel.secret("...")`. Values you did not
change keep the same encrypted text, so diffs show only real changes. Caravel uses
`$VISUAL` or `$EDITOR`; a graphical editor must be told to wait, as in
`EDITOR="code --wait"` or `EDITOR="zed --wait"`. If yours returns at once, Caravel asks you
to press Enter after saving. A file you have not changed is never written.

The decrypted file is deleted when you close the editor, and also if the terminal is closed.
Caravel turns off the copies that Vim and Neovim keep, such as swap and undo files. Other editors
may keep their own, such as the local history in VS Code; turn that off for these files.

The first time a file is encrypted, Caravel shows who will be able to read it and asks.

Write the text directly inside `caravel.encrypt("...")` or `caravel.encrypt([[...]])`. Caravel
refuses to save a file that uses `caravel.encrypt` in a way it cannot follow, such as with a
variable, because the value would stay in plain text.

Other ways in:

```sh
# asks for the value, then prints "..." to put inside caravel.secret( )
caravel secrets encrypt --for data/web1.cvl

# encrypt a whole file
caravel secrets encrypt --for data/web1/tls.key.age --file tls.key

caravel secrets decrypt data/web1.cvl
```

### In a script

Without a terminal, `encrypt` reads the value from its input, so any program can supply it. This
makes a password that nobody ever sees, and writes the data file for `web1`:

```sh
value=$(openssl rand -base64 24 | caravel secrets encrypt --for data/web1.cvl --yes)
echo "return { db_password = caravel.secret($value) }" > data/web1.cvl
```

The same way, `pass show web1/db | caravel secrets encrypt ...` takes one from a password manager.
One newline at the end is left out. `--yes` skips the question about who can read the file, so
check `[secrets]` in `Caravel.toml` first. No private key is needed, only the public ones there.

`--string "hunter2222"` works too, but leaves the secret in your shell history.

## Whole files

Private keys and other whole files can be encrypted too. They end in `.age`, and live under
`data` because the folder says [who can read them](#who-can-read-what). Here `web1` gets the
key for its website.

**1. Encrypt it** into the folder of the host that needs it:

```sh
caravel secrets encrypt --for data/web1/web.key.age --file ~/web.key
```

```text
data/web1/web.key.age          + lucas  + web1
...
wrote data/web1/web.key.age
it can be read by: lucas, web1
```

The original is still there in plain text, so delete it or keep it somewhere safe. Never put
it in the project.

**2. Commit** the encrypted file, and the lock that records its readers:

```sh
git add data/web1/web.key.age secrets.lock
git commit -m "Add the web key for web1"
```

**3. Use it** as the `source` of a `File`. It is decrypted as it is copied:

```lua
caravel.core.File{
  path = "/etc/ssl/private/web.key",
  source = "data/web1/web.key.age",
  owner = "root",
  mode = "0600",
}
```

For a file that several hosts need, choose a path outside their folders and list it:

```toml
[secrets.shared]
"data/tls/wildcard.key.age" = ["web1", "web2"]
```

**To look at one,** print it with `caravel secrets decrypt data/web1/web.key.age`. **To replace
one,** run the command from step 1 again with the new file. `secrets edit` is only for `.cvl`
files.

For something short, such as a password or token, an encrypted value in a data file is easier.
An encrypted file cannot be inside a folder that is copied as a whole.

## What Caravel hides

Once a value has been decrypted:

- it is shown as `(secret)` in printed output, errors and run reports;
- a `File`, `FileLine`, `Exec` or `PackageRepo` that contains it is treated as `sensitive`, so
  no diff, command or output is shown;
- a `Timer`, `Cron`, `Mount`, `Archive` or `GitRepo` refuses it, as other users could see it there;
- a new file holding it is created with mode `0600` unless you set `mode`.

This is a safety net, not a guarantee. A changed copy, such as a base64 form, is not
recognised, and values shorter than 4 characters are not masked in text. A secret you
write to a file is in that file in plain text, so set its owner and mode. Keep secrets out
of facts and file names.

## Changing who can read

After changing `Caravel.toml`, run:

```sh
caravel secrets sync
```

It shows what will change, asks before giving anyone new access, and encrypts the affected
files again. **Read the whole list**, including the names marked `already`: anyone who can
push to the repository can add their key and wait for you to encrypt something for it.

`caravel validate` fails if you forgot, and needs no key, so it suits CI.

### Adding a host

1. Run `sudo caravel secrets keygen` on it.
2. Add its public key to `[secrets.hosts]`, and its name to any shared files it needs,
   unless a pattern such as `"web*"` already covers it.
3. Write its own secrets with `caravel secrets edit data/<host>.cvl`.
4. Run `caravel secrets sync`, then commit.

### Removing a host

Delete its key line, its data file and folder, and its name in shared lists. Run
`caravel secrets sync`. Files it could read are encrypted again without it. It can still
open old versions in the repository's history, so change the real passwords too.

### When a host is compromised

The attacker has its key and can read whatever that key could, including old versions in
the repository's history.

1. Cut the host off, including its access to the repository.
2. **Change the real passwords and keys** it could read, where they are used. Nothing else
   protects you.
3. Remove it as above, store the new values with `secrets edit`, commit and push.
4. Rebuild the machine, make a new key and add it again.
5. Apply on the other hosts so they get the new shared values.

## Merge conflicts

If `secrets.lock` conflicts, delete it and run `caravel secrets sync`, which makes it again and
encrypts every secret file for the readers in `Caravel.toml`. An admin can always do this.

Changing who can read a file also changes every value in it. If a data file conflicts, keep
either version of each value, then do the same.

## Moving a secret file

A secret only opens in the file it was made for, so renaming a file is not enough:

```sh
caravel secrets decrypt data/old.cvl --out data/new.cvl
caravel secrets edit data/new.cvl      # save it as it is, and the values are encrypted
rm data/old.cvl
caravel secrets sync
```

Between the first two commands the values are in plain text on disk. Do not commit then. For
a `.age` file, use `secrets decrypt --out` and then `secrets encrypt --file`.

## Keys and quantum computers

Caravel uses age's classic keys. age also has post-quantum keys, but each public key is
about 2,000 characters, too long to manage by hand. Someone who records your repository
today might be able to break classic keys with a future quantum computer, so change
long-lived secrets from time to time.
