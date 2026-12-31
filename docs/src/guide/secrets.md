# Data and secrets

**Learn:** tutorials [3](tutorial-secrets.md) and [7](tutorial-shared-secrets.md) · **How it works:** [How secrets are protected](secrets-protection.md)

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

**Give each host only what it needs.** Somebody who breaks into a host gets every secret that its key opens, and old versions
of them too. A host that can read one password costs you one new password that day, and one that can read them all costs you all
of them. So Caravel gives each host its own secrets, and you say which files are shared, and with whom.

Every person and every host has its own [age](https://age-encryption.org) key. Private keys never leave the machine they were made
on. A person's key is usually a **global** one, which opens every secret of the project. The key of a host opens the files that the
host may read.

## Who can read what

| File | Who can read it |
|---|---|
| `data/<host>.cvl`, and anything under `data/<host>/` | that host |
| `data/common.cvl`, and anything under `data/common/` | every host of the project |
| a file listed in `[secrets.files]` | the hosts listed, in addition to those above |
| any other file | no host |

Global keys can read all of them. `<host>` is the host's short name, as in `facts.network.hostname`, so no host can be called
`common`.

`Caravel.toml` has all of it:

```toml
[tags]
web = ["web*"]
db = ["db1", "db2"]

[secrets.global]
anne = "age1..."

[secrets.hosts]
web1 = "age1..."
db1 = "age1..."
db2 = "age1..."
mail1 = "age1..."

[secrets.files]
"data/smtp.cvl" = ["mail1", "@web"]
```

- **`[tags]`** is yours to write. A tag is a name for several hosts.
- **`[secrets.files]`** says who shares a file. Each entry is a host, a tag with `@` before it, or a pattern such as `"web*"`, in which
  `*` stands for any text. `caravel secrets share` and `unshare` change it, or you do.
- **`[secrets.global]`** and **`[secrets.hosts]`** are the public keys, which `caravel secrets global` and `caravel secrets host` change.
- **`[secrets.keys]`** appears by itself. Every file with secrets has a key pair of its own, and this is the public half. Leave it alone.

A host that you add later and that fits a pattern or a tag can read the file too, so keep in such a file only what all of them need.

Public keys are not secret, so commit them. **Review every change of `Caravel.toml` with care**: a new line under `[secrets.global]`
can lead to somebody who reads everything.

## Make a key, add it, apply it

Access always takes the same three steps, for the first key of a project and for the hundredth, for people and for hosts:

| Step | Command | Who does it |
|---|---|---|
| 1. Make a key | `caravel secrets key create`, or `caravel secrets key create --host` on a host | whoever the key is for, on their own machine |
| 2. Add it | `caravel secrets global add NAME KEY`, or `caravel secrets host add NAME KEY` | anybody who works on the project |
| 3. Apply it | `caravel secrets rekey` | somebody whose global key is applied already |

`Caravel.toml` says who **should** be able to read the secrets. `caravel secrets rekey` makes it so, by encrypting them for exactly
those people and hosts. Until then, a new key opens nothing, and a removed one still works. Run it after every change of `[tags]` or
`[secrets]`, also one that came with a merge. `caravel lint` fails until somebody has.

In a new project, nobody has a global key yet, so the third step is up to whoever added the first one.

### Setting up a project

Anne starts a project, on her own computer:

```sh
caravel init my-config
cd my-config
caravel secrets key create
```

```text
private key: /home/anne/.config/caravel/key.txt (keep it safe)
public key:  age1...
```

She adds the public key, and applies it:

```sh
caravel secrets global add anne age1...
caravel secrets rekey
```

```text
anne is new in [secrets.global], and will be able to read everything: age1...

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

**Back the key up, or add a second global key.** If all of them are lost, nobody can change the secrets or give access to them.

### Adding a second global key

Jack makes a key on his own computer, in the same way:

```sh
caravel secrets key create
```

The public key goes in `Caravel.toml`. Jack can add it and push that, or send the key to Anne, who does it:

```sh
caravel secrets global add jack age1...
```

```text
added jack to [secrets.global] in Caravel.toml
Not applied yet: `caravel secrets rekey` does that
```

Jack cannot do the last step, or anybody who can push to the repository could let themselves in. So Anne does:

```sh
caravel secrets rekey
```

```text
jack is new in [secrets.global], and will be able to read everything: age1...
data/smtp.cvl                  + jack  (already: anne, db1, mail1)

Go on? [y/N] y
applied: the secrets can be read by exactly those that Caravel.toml says
```

Before you answer, make sure that the key came from that person, for example by comparing it on the phone.

### Adding a host

On the host, make its key. This prints the public half:

```sh
sudo caravel secrets key create --host      # writes /etc/caravel/key.txt
```

In the project, add it under the host's short name, and apply it:

```sh
caravel secrets host add web1 age1...
caravel secrets rekey
```

If you can log in to the host with SSH as root, one command does the first two steps. `-` reads the key from what the other command
prints:

```sh
ssh root@web1 caravel secrets key create --host | caravel secrets host add web1 -
```

You can add many hosts, and then run `rekey` once.

### When a script sets up the host

What makes your machines, such as Terraform or a script, can make the key before the machine is there. `--key-file` puts it in
another file:

```sh
caravel secrets key create --host --key-file web7.key | caravel secrets host add web7 -
caravel secrets rekey --yes
```

Bring `web7.key` to the machine as `/etc/caravel/key.txt`, with the owner `root` and mode `0600`, and delete the copy. Whoever has seen that
file can read the secrets of the host, so keep it out of the project and out of logs.

`rekey` needs a global key. If the script should not have one, leave that step to a person.

### Keys

| Command | What it does |
|---|---|
| `caravel secrets key create` | makes your key, in `~/.config/caravel/key.txt` |
| `sudo caravel secrets key create --host` | makes the key of this machine, in `/etc/caravel/key.txt` |
| `caravel secrets key show` | prints the public half of your key; with `--host`, that of the machine |

A key that is there is never replaced. `key create` then prints its public half, so a script that sets up machines can
run it every time. To make a new key, move the old file away first.

To keep a host's key elsewhere, set `key_file` in its [settings](../reference/config-toml.md) first.

### What is applied

`caravel secrets status` shows who should be able to read each file, and what is not applied yet. It needs no key:

```text
global: anne
hosts:  db1, web1, web2

Caravel.toml has changes that are not applied: run `caravel secrets rekey`

data/db1.cvl   anne, db1
data/smtp.cvl  anne, db1, web1  (not applied yet: + web1)
data/web1.cvl  anne, web1
data/web2.cvl  anne, web2  (not encrypted yet)
```

`+ web1` means that `web1` should be able to read the file, but cannot yet, and `- web1` that it should not, but still can.
`--output json` prints the same for a program.

### The quickest way to begin

With one or two servers, you can start with a single key. Make yours, add it, apply it, and copy `~/.config/caravel/key.txt` to each host as
`/etc/caravel/key.txt`, with the owner `root` and mode `0600`. All of them can then read everything.

**This also means that whoever breaks into any one of them has every secret, and can change them and give access to others.** Do this to try things
out, and give each host a key of its own before you depend on it: make one on each host, add them, run `rekey`, and then
[replace the global key](#replacing-a-key) that was copied around.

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

Each becomes `caravel.secret("...")`. If any of them cannot be encrypted, nothing is changed. This takes your global key.

**A new file can be read only by you at first.** To let the others read it, such as the host it is for, apply that:

```sh
caravel secrets rekey
```

You need this once for each new file, and not when you change a value or add one. If a colleague made the file, `encrypt` and `edit` also ask you to run `rekey` once, which shows you who can read it.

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

Afterward, Caravel shows who can read the file now, and who can only after a `rekey`. Editing never gives
anyone access: only `rekey` does. So run it after you made a new file.

Write the text directly inside `caravel.encrypt("...")` or `caravel.encrypt([[...]])`. Caravel
refuses to save a file that uses `caravel.encrypt` in a way it cannot follow, such as with a
variable, because the value would stay in plain text.

Other ways in:

```sh
# asks for the value, then prints "..." to put inside caravel.secret( )
caravel secrets encrypt --to data/web1.cvl

# encrypt a whole file
caravel secrets encrypt --to data/web1/tls.key.age --file tls.key

caravel secrets decrypt data/web1.cvl
```

### In a script

Without a terminal, `encrypt` reads the value from its input, so any program can supply it. This
makes a password that nobody ever sees, and writes the data file for `web1`:

```sh
value=$(openssl rand -base64 24 | caravel secrets encrypt --to data/web1.cvl)
echo "return { db_password = caravel.secret($value) }" > data/web1.cvl
```

The same way, `pass show web1/db | caravel secrets encrypt ...` takes one from a password manager.
One newline at the end is left out. If the file is new, run `caravel secrets rekey` afterward, so that `web1` can read it.

Encrypting takes a global key, as Caravel uses it to check that nobody changed who can read the file. So a CI job that stores secrets needs one, and can then read all
of them. It is better to do this on your own computer.

`--string "pieces-of-eight"` works too, but leaves the secret in your shell history.

The other commands work without a terminal too. This sets up secrets for a project and a host, encrypts what is written
as `caravel.encrypt("...")`, and keeps the keys in a folder of their own:

```sh
caravel secrets key create --key-file /secure/ci.txt | caravel secrets global add ci -
caravel secrets key create --host --key-file /secure/web1.txt | caravel secrets host add web1 -
caravel secrets rekey --yes --key-file /secure/ci.txt
caravel secrets encrypt --key-file /secure/ci.txt
caravel secrets rekey --yes --key-file /secure/ci.txt
```

`--key-file` is only needed for keys that are not in the usual places. Without `--yes`, `rekey` prints what it would
do, changes nothing, and exits with 1. `caravel apply` takes `--key-file` too, to try code with the key of a host.

## Whole files

Private keys and other whole files can be encrypted too. They end in `.age`, and live under
`data` because the folder says [who can read them](#who-can-read-what). Here `web1` gets the
key for its website.

**1. Encrypt it** into the folder of the host that needs it:

```sh
caravel secrets encrypt --to data/web1/web.key.age --file ~/web.key
```

```text
wrote data/web1/web.key.age
its secrets can be read by: anne
Not applied yet: `caravel secrets rekey` lets these read it too: web1
```

```sh
caravel secrets rekey
```

The original is still there in plain text, so delete it or keep it somewhere safe. Never put
it in the project.

**2. Commit** the encrypted file, and the two files with its key:

```sh
git add data/web1/web.key.age Caravel.toml secrets.lock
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

For a file that several hosts need, choose a path outside their folders, and share it:

```sh
caravel secrets share data/tls/wildcard.key.age web1 web2
caravel secrets rekey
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
caravel secrets encrypt --to data/web1.cvl < account.json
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

These commands change `Caravel.toml`, and nothing else. `caravel secrets rekey` then applies all changes at once:

```sh
caravel secrets host add web2 age1...
caravel secrets host remove web2
caravel secrets host list

caravel secrets global add grace age1...
caravel secrets global remove grace
caravel secrets global list

caravel secrets share data/smtp.cvl mail1 @web
caravel secrets unshare data/smtp.cvl @web
```

You can also edit `Caravel.toml` by hand. The commands keep your comments, and refuse some mistakes, such as one key under two names, a private key, or a
name that no host has.

About `rekey`:

- **It asks first**, and shows each file with who gets access and who loses it. In a script, `--yes` skips the question.
- **Read the whole list.** Anyone who can push to the repository can add their key to `Caravel.toml`, and wait for you to apply it. New global keys
  come first, on a line of their own.
- **All or nothing.** If anything goes wrong, all files stay as they were.
- **A new reader changes no secret.** It only gets the key of the file, so the diff is small.
- **A reader who is taken away changes all secrets in the file**, as the file gets a new key and is encrypted again.

Commit everything that it changed together: `Caravel.toml`, `secrets.lock`, and the data files.

`caravel lint` fails if something is not applied, and needs no key, so it suits CI.

### Replacing a key

A machine that was installed again has a new key, and so may a person. `add` refuses to put it in the place of the old one, as that could
also be a mistake, or somebody else's key. If it is right, say so:

```sh
caravel secrets host add web1 age1... --replace
caravel secrets rekey
```

Whoever has a copy of the old private key can still open old versions of the secrets.

### Removing a host

```sh
caravel secrets host remove web1
caravel secrets rekey
```

If a list in `[secrets.files]` names the host, take it out there first, with `unshare`. Its own files, such as `data/web1.cvl`, stay until you delete them.

**Then change the passwords themselves.** The host can still open old versions in the repository's history. `rekey` lists the files that it could
read.

### Removing a global key

```sh
caravel secrets global remove grace
caravel secrets rekey
```

This does not reach the versions that Grace has already, so change the passwords, which here are all of them. The last global key cannot be
removed. If you remove your own, a warning says so before you answer.

### When a host is compromised

The attacker has its key and can read whatever that key could, including old versions in
the repository's history.

1. Cut the host off, including its access to the repository.
2. **Change the real passwords and keys** it could read, where they are used. Nothing else
   protects you.
3. [Remove it](#removing-a-host), store the new values with `secrets edit`, commit and push.
4. Rebuild the machine, make a new key and [add it](#adding-a-host) again.
5. Apply on the other hosts so they get the new shared values.

## The lock file

`secrets.lock` holds the private key of each file, encrypted once for each of its readers. **Commit it, and never delete it: without it, nobody can open the
secrets.** If it is gone, get it back from git. Do not edit it, apart from solving a merge conflict.

If two people changed it, keep the lines of both sides, in `secrets.lock` and in `[secrets.keys]` in `Caravel.toml`. Then run `caravel secrets rekey` and
`caravel lint`. If both changed the same file with secrets, or if one of them removed a reader of that file, take that file, its line in `[secrets.keys]` and its table in `secrets.lock`
from the same side, and make the other change again.

## Moving a secret file

A secret only opens in the file it was made for, so renaming a file is not enough:

```sh
caravel secrets decrypt data/old.cvl --out data/new.cvl
caravel secrets encrypt data/new.cvl
rm data/old.cvl
caravel secrets rekey
```

Between the first two commands the values are in plain text on disk. Do not commit then. For
a `.age` file, use `secrets decrypt --out` and then `secrets encrypt --file`.

## Several projects

**Here be dragons.** Most people should have one project, with one set of keys.

Whoever has a global key can read everything in the project, and there is nothing in between. So people who may not read each other's secrets, such as two teams,
need projects of their own, each with its own `Caravel.toml`, `secrets.lock` and global keys. They can be folders in one repository.

- A key only counts in the projects that list it. A host can have the same key in several of them.
- A tag only counts in its own project, so two projects can each have a tag `web` and mean other hosts.
- A secret that two projects need has to be in both, and changed in both.
- Whoever can write to a project that a host applies is root on that host, and so can read every secret that the host can read, also those of other projects.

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
