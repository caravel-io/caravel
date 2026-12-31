# Data and secrets

New to this? [Tutorial 3](tutorial-secrets.md) encrypts a password step by step, and
[Tutorial 7](tutorial-shared-secrets.md) does it for several hosts, with a second admin and a break-in.
[How secrets are protected](secrets-protection.md) says what is encrypted how, and who could read what.

## Data is just Lua

There is no separate data language or lookup hierarchy. Put values in a file that returns
a table, and `require` it. Facts choose which file a host gets:

```lua,ignore
-- data/common.cvl
return {
  ntp_server = "pool.ntp.org",
}
```

```lua,ignore
-- init.cvl
local common = require("data/common")
local data = require("data/" .. facts.network.hostname)
```

`caravel.merge` puts them together. Values of the host win, also deep inside, and lists are replaced as a
whole:

```lua,ignore
local data = caravel.merge(common, require("data/" .. facts.network.hostname))
```

## JSON, YAML and TOML

Many programs have their settings in one of these. Write them as a table, and have Caravel turn it into
text:

```lua
local conf = caravel.core.File{
  path    = "/etc/docker/daemon.json",
  content = caravel.json.encode({
    ["log-driver"] = "json-file",
    ["log-opts"] = {
      ["max-size"] = "10m",
      ["max-file"] = "3",
    },
  }),
}

caravel.core.Service{
  name       = "docker",
  restart_if = { conf.changed },
}
```

Keys are always in the same order, so the file only changes when the table does. The other way round, you
can use data that another program made:

```lua,ignore
local users = caravel.yaml.decode(caravel.read("data/users.yaml"))
```

| Function | What it gives |
|---|---|
| `caravel.json.encode(value)`, `caravel.json.decode(text)` | JSON from a table, and a table from JSON |
| `caravel.yaml.encode(value)`, `caravel.yaml.decode(text)` | the same for YAML |
| `caravel.toml.encode(value)`, `caravel.toml.decode(text)` | the same for TOML |
| `caravel.read(path)` | the text of a file in the project |
| `caravel.merge(a, b, ...)` | a new table with everything in the given ones; the last one wins |
| `caravel.base64.encode(text)`, `caravel.base64.decode(text)` | text in base64, and back |
| `caravel.sha256(text)` | the SHA-256 checksum |

Good to know:

- An empty table is written as `{}`. Where a program wants an empty list, use `caravel.json.decode("[]")`.
- `null` becomes `nil`, so its key is not there. A list with `null` in it is an error.
- Dates in TOML become text.
- What you make from a secret is a secret too: it is hidden in the output, and the `File` that it goes into
  is `sensitive`. See [Secrets in JSON, YAML and TOML](#secrets-in-json-yaml-and-toml).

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
  path    = "/etc/app.conf",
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
anne = "age1..."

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
too, so keep in such a file only what all of them need.

Each value is encrypted for every one of its readers, so it grows by about 130 characters for each of them: with 100 hosts, a password takes about 14,000. It stays on
one line. When a host is added or removed, `caravel secrets sync` writes every value in the file anew.

Public keys are not secret; commit them. **`Caravel.toml` alone decides who can read what**,
so review changes to it with care: a new line under `[secrets.admins]` can open every secret.

Caravel also keeps `secrets.lock`, a note of who each file was last encrypted for, so that it
can tell what is out of date. Commit it too, and do not edit it.

`caravel secrets status` shows who can read each file, and what is out of date. It needs no key:

```text
admins: anne
hosts:  db1, web1, web2

data/db1.cvl   anne, db1
data/smtp.cvl  anne, db1, web1  (out of date: + web1)
data/web1.cvl  anne, web1
data/web2.cvl  anne, web2  (not encrypted yet)
```

`+ web1` means that `web1` may read the file according to `Caravel.toml`, but cannot open it yet, and `- web1` that
it may not, but still can. `--output json` prints the same for a program.

## Setting up

There are two kinds of keys. A person has one on their own computer, and is an **admin**: the key opens every secret of
the project. A host has one too, which opens only the secrets of that host. Both have a private half, which stays in a
file on the machine where it was made and is never printed, and a public half, which goes in `Caravel.toml`.

In your project, on your own computer:

```sh
caravel init my-config
cd my-config
caravel secrets init --name anne
```

That makes your key, in `~/.config/caravel/key.txt`, and lists you as an admin. **Back the
key up, or add a second admin.** If every admin key is lost, nobody can edit the secrets.

On each host, make its key. This prints the public half:

```sh
sudo caravel secrets key create --host      # writes /etc/caravel/key.txt
```

In the project, add the host under its short name, with that public key:

```sh
caravel secrets host add web1 age1...
```

It shows what the host will be able to read, and asks. Then it writes the key to `[secrets.hosts]` in `Caravel.toml`, and
encrypts what the host may read again, so that it can open it.

If you can log in to the host with SSH as root, one command does both parts. `-` reads the key from what the other
command prints:

```sh
ssh root@web1 caravel secrets key create --host | caravel secrets host add web1 -
```

The commands for keys are:

| Command | What it does |
|---|---|
| `caravel secrets key create --admin` | makes your key, in `~/.config/caravel/key.txt` |
| `sudo caravel secrets key create --host` | makes the key of this machine, in `/etc/caravel/key.txt` |
| `caravel secrets key show` | prints the public half of the keys that you can read; `--admin` or `--host` chooses one |

A key that is there is never replaced. `key create` then prints its public half, so a script that sets up machines can
run it every time. To make a new key, move the old file away first.

To keep a host's key elsewhere, set `key_file` in its [settings](../reference/config-toml.md) first.

## Encrypting what you have written

Write secrets in any editor, wrapped in `caravel.encrypt("...")`:

```lua,ignore
return {
  port = 8080,
  db_password = caravel.encrypt("pieces-of-eight"),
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

It adds a pre-commit hook that [checks syntax and secrets](projects.md#checking-every-change), without
running your code.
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
  db_password = caravel.encrypt("pieces-of-eight"),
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

`--string "pieces-of-eight"` works too, but leaves the secret in your shell history.

The other commands work without a terminal too. This sets up a project with an admin and a host, encrypts what is written
as `caravel.encrypt("...")`, and keeps the keys in a folder of their own:

```sh
caravel secrets init --name ci --key-file /secure/admin.txt
caravel secrets key create --host --key-file /secure/web1.txt
caravel secrets key show --key-file /secure/web1.txt | caravel secrets host add web1 - --yes --key-file /secure/admin.txt
caravel secrets encrypt --yes --key-file /secure/admin.txt
```

`--key-file` is only needed for keys that are not in the usual places. Without `--yes`, the commands that give access print who would
get it, change nothing, and exit with 1. `caravel apply` takes `--key-file` too, to try code with the key of a host.

## Whole files

Private keys and other whole files can be encrypted too. They end in `.age`, and live under
`data` because the folder says [who can read them](#who-can-read-what). Here `web1` gets the
key for its website.

**1. Encrypt it** into the folder of the host that needs it:

```sh
caravel secrets encrypt --for data/web1/web.key.age --file ~/web.key
```

```text
data/web1/web.key.age          + anne  + web1
...
wrote data/web1/web.key.age
it can be read by: anne, web1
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
  path   = "/etc/ssl/private/web.key",
  source = "data/web1/web.key.age",
  owner  = "root",
  mode   = "0600",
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

## Secrets in JSON, YAML and TOML

Only two kinds of file in a project can hold something encrypted: `.cvl` files, with `caravel.secret("...")`
around single values, and `.age` files, which are encrypted as a whole. A JSON, YAML or TOML file cannot
have encrypted values in it, as with eyaml or SOPS. `caravel lint` does not notice a password in such a
file either. What to do instead depends on what you have.

**A program wants a settings file with a password in it.** Encrypt only the password, in a data file:

```lua,ignore
-- data/web1.cvl
return {
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24..."),
}
```

Then write the settings as a table, and have Caravel turn it into text:

```lua,ignore
local data = require("data/web1")

caravel.core.File{
  path    = "/etc/shop/config.json",
  content = caravel.json.encode({
    database = {
      host = "db1",
      user = "shop",
      password = data.db_password,
    },
    port     = 8443,
  }),
  owner   = "root",
  group   = "shop",
  mode    = "0640",
}
```

`caravel.yaml.encode` and `caravel.toml.encode` work in the same way. The password is written as the format
needs it, for example with a backslash before a quote. The file is `sensitive`, so its content is in no diff
and no report.

**Most values are no secret, and are in a YAML file already.** Leave them there, put the secrets in a `.cvl`
file, and combine the two:

```lua,ignore
local plain = caravel.yaml.decode(caravel.read("data/shop.yaml"))
local data = caravel.merge(plain, require("data/web1"))
```

**You were given a whole file**, such as the JSON file with the credentials of a cloud account. If it only has
to be put in place, encrypt it as [a whole file](#whole-files), and use it as the `source` of a `File`.
`caravel.read` does not read `.age` files.

**You need values from a document that is secret.** Encrypt its text as one value. In `caravel secrets edit`, put it
between `[[` and `]]`:

```lua,ignore
-- data/web1.cvl
return {
  account = caravel.encrypt([[
{ "user": "shop", "token": "d41d8cd98f00" }
]]),
}
```

It can also come from a file or a program, as [in a script](#in-a-script). This prints the text to put inside
`caravel.secret( )`:

```sh
caravel secrets encrypt --for data/web1.cvl --yes < account.json
```

In the manifest, decode it:

```lua,ignore
local account = caravel.json.decode(require("data/web1").account)
```

Prefer to encrypt single values where you can, as this way has disadvantages:

- **`caravel lint` and `caravel validate` see less.** They do not read secrets, so they do not know what is in the document. Every value in
  it is `(secret)`, also one that does not exist, and a loop over it does nothing. So a misspelled name is only found by
  `caravel apply --check` on a host that can read the secret.
- **All text and numbers in the document count as secrets** if they have 4 characters or more, whether they are secret or not. If
  the document has the user name `postgres`, that word is shown as `(secret)` wherever it appears in the output. Something
  shorter is not hidden, as it would be found by chance in much of the output. The names of the keys, such as `user`, are
  not hidden.

If the text is not valid, the message does not say where, as it could show a part of the secret.

## What Caravel hides

Once a value has been decrypted:

- it is shown as `(secret)` in printed output, errors and run reports;
- a `File`, `FileLine`, `Exec` or `PackageRepo` that contains it is treated as `sensitive`, so
  no diff, command or output is shown;
- what a command prints counts as a secret if the `command` or its `environment` holds one, also when you use `stdout` elsewhere;
- a resource of a [module in Rust](modules.md#writing-a-module-in-rust) either does the same or refuses
  it;
- a `Timer`, `Cron`, `Mount`, `Archive` or `GitRepo` refuses it, as other users could see it there,
  and so does a `File` with an address as its `source`;
- the old version of a file holding it is kept for [`caravel history`](history.md) like any other, in plain text that only
  root can read;
- there is a warning if every user can read the file that it goes into, and you did not set `mode`:

  ```text
  warning: /etc/shop/shop.conf holds a secret, but every user can read it (mode 0644); recommend setting `mode` to "0600"
  ```

A new file has mode `0644`, as always on Linux, and one that is there keeps its mode. So set `mode` on
every file with a secret. If every user may read it, set `mode = "0644"`, and the warning is gone.
Otherwise, use `"0600"`, or find out as which user or
group the service runs, and say who can read the file:

```lua,ignore
local data = require("data/web1")
caravel.core.File{
  path    = "/etc/shop/shop.conf",
  content = "password = " .. data.db_password .. "\n",
  owner   = "root",
  group   = "shop",
  mode    = "0640",
}
```

This is a safety net, not a guarantee. What the [functions in `caravel`](#json-yaml-and-toml)
make from a secret is recognized, such as its base64 form, but not a copy that your own code changed.
Values shorter than 4 characters are not masked in text. One such as `true` or `1234` is, but then also
where the same text is there by chance, so `caravel secrets` warns of values with fewer than 8 characters. A secret you
write to a file is in that file in plain text, so set its owner and mode. Keep secrets out
of facts and file names.

## Changing who can read

`caravel secrets host` and `caravel secrets admin` change the keys in `Caravel.toml`, and encrypt the secrets again in the
same step:

```sh
caravel secrets host add web2 age1...
caravel secrets host remove web2
caravel secrets host list

caravel secrets admin add grace age1...
caravel secrets admin remove grace
caravel secrets admin list
```

- **They ask first**, and show each file with who gets access to it. In a script, `--yes` skips the question.
- **All or nothing.** If one secret cannot be encrypted again, `Caravel.toml` and all other files stay as they were.
- **Only an admin can use them**, as somebody has to open the secrets to encrypt them again. Until a project has its first
  secret, no key is needed.
- **They give access to nobody else.** If somebody put another key in `Caravel.toml`, for example in a merge, they stop,
  and `caravel secrets sync` shows that key and asks about it.
- Comments and everything else in `Caravel.toml` stay as you wrote them.
- A key that is listed under another name is refused, such as your own as that of a host.

Commit `Caravel.toml`, `secrets.lock` and the changed data files together.

You can also edit `Caravel.toml` by hand, and for `[secrets.shared]` there is no other way. Afterward, run:

```sh
caravel secrets sync
```

It shows what will change, asks before giving anyone new access, and encrypts the affected
files again. **Read the whole list**, including the names marked `already`: anyone who can
push to the repository can add their key and wait for you to encrypt something for it.

`caravel lint` fails if you forgot, and needs no key, so it suits CI.

### Adding a host

1. Run `sudo caravel secrets key create --host` on it.
2. Run `caravel secrets host add <host> <key>` in the project, with the public key that it printed.
3. Write its own secrets with `caravel secrets edit data/<host>.cvl`.
4. If it needs shared files that no pattern such as `"web*"` covers, add its name to them in `[secrets.shared]`, and
   run `caravel secrets sync`.
5. Commit.

### Replacing a host's key

A machine that was installed again has a new key. `host add` refuses to put it in the place of the old one, as that could
also be a mistake, or somebody else's machine. If it is right, say so:

```sh
caravel secrets host add web1 age1... --replace
```

Whoever has a copy of the old private key can still open old versions of the secrets.

### Removing a host

1. Delete the data file and folder of the host, and take its name out of the lists in `[secrets.shared]`. Caravel does not
   do this for you, and `host remove` tells you what is left.
2. Run `caravel secrets host remove <host>`. The files it could read are encrypted again without it.
3. **Change the passwords themselves.** The host can still open old versions in the repository's history. The command
   lists the files with the secrets that it could read.

### Adding and removing admins

A second admin makes a key on their own computer, and sends you the public half that this prints:

```sh
caravel secrets key create --admin
```

Then run `caravel secrets admin add grace age1...`. Make sure that the key came from that person, for example by comparing
it on the phone, as it will open every secret.

`caravel secrets admin remove grace` takes the access away again. This does not reach the versions that Grace has already, so
change the passwords, which for an admin are all of them. The last admin cannot be removed. If you remove yourself, a
warning says so before you answer.

### When a host is compromised

The attacker has its key and can read whatever that key could, including old versions in
the repository's history.

1. Cut the host off, including its access to the repository.
2. **Change the real passwords and keys** it could read, where they are used. Nothing else
   protects you.
3. [Remove it](#removing-a-host), store the new values with `secrets edit`, commit and push.
4. Rebuild the machine, make a new key and [add it](#adding-a-host) again.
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

## Not FIPS validated

age uses X25519 and ChaCha20-Poly1305, and Caravel does not use FIPS-validated cryptography today. FIPS mode of the
system does not change that, and nothing warns you. If you handle controlled unclassified information (CUI) of the
government of the United States, do not count on `caravel secrets` to protect it, nor a password that is all that stands
between somebody and it, before your assessor or agency has agreed.

## Keys and quantum computers

Caravel uses age's classic keys. age also has post-quantum keys, but each public key is
about 2,000 characters, too long to manage by hand. Someone who records your repository
today might be able to break classic keys with a future quantum computer, so change
long-lived secrets from time to time.
