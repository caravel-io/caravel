# Secrets

Passwords, tokens and private keys are encrypted in your project, so you can commit them with the rest of the code. Each host can only
decrypt what is meant for it.
[Secrets without a secrets server](secrets-without-a-server.md) describes the encryption, and who can read what.

```lua,ignore
-- data/web1.cvl
return {
  port = 8080,
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24..."),
}
```

In a manifest, `unseal()` opens the secrets of a data file. After that, each of them is an ordinary string:

```lua,ignore
local host = require("data/web1")
host.unseal()

caravel.core.File{
  path    = "/etc/app.conf",
  content = `password={host.db_password}\n`,
  mode    = "0600",
}
```

## Set up secrets

There are two kinds of keys. An **admin** is a person, who can read and change every secret. A **host** can only read its own.
Each key has a public half, which you may show to anyone, and a private half, which stays on the machine it was made on.

Begin with a key for yourself, on your own computer. This command creates it, saves it to `~/.config/caravel/key.txt`, and prints the public half:

```sh
caravel secrets key create
```

```text
private key: /home/blackbeard/.config/caravel/key.txt (keep it safe)
public key:  age1...
```

With the public key, you can add yourself as the first admin of the project. The name is only a label, which shows whose key it is, and has no other effect:

```sh
caravel secrets admin add blackbeard <public key>
```

```text
created secrets.toml, the list of who can read the secrets: it holds only public keys, and is safe to commit
added blackbeard to [admins] in secrets.toml
```

Each host needs a key of its own as well. With `--host`, the same command creates one for the machine, and saves it to `/etc/caravel/key.txt`:

```sh
sudo caravel secrets key create --host
```

Then add the host to the project, back on your own computer. This takes its short name, which decides what it can read: `data/<hostname>.cvl` and `data/<hostname>/`.

```sh
caravel secrets host add <hostname> <public key>
```

If you can log in to the host as root, one command can create the key and add it. `-` takes the key from what the other command prints:

```sh
ssh root@web1 caravel secrets key create --host | caravel secrets host add web1 -
```

Keep a copy of your private key in a safe place, or add a second admin. If all admins lose their keys, nobody can change the secrets any more.

## Write a secret

```sh
caravel secrets edit data/web1.cvl
```

Your editor opens with everything decrypted. Put what should be secret in `caravel.encrypt("...")`:

```lua,ignore
return {
  port = 8080,
  db_password = caravel.encrypt("pieces-of-eight"),
}
```

When you save and close it, Caravel encrypts the value, and says which hosts can read it. You and the other admins can read every file, so they are not listed each time:

```text
saved data/web1.cvl
its secrets can be read by: web1
```

To change it later, run the same command again. Values that you did not change stay as they are, so a diff shows only real changes.

Caravel uses `$VISUAL` or `$EDITOR`. A graphical editor has to wait, as in `EDITOR="code --wait"`. While you edit, the decrypted file is in a folder that only you can enter,
in memory where the system has `/dev/shm`. It is deleted when the editor closes. Caravel turns off the copies that Vim and Neovim make. Other editors may keep their own, such as the local history of VS Code, so turn
that off for these files.

### With any editor

You can also write `caravel.encrypt("...")` in the file yourself, and then encrypt everything that is waiting, in the whole project or in one file:

```sh
caravel secrets encrypt
caravel secrets encrypt data/web1.cvl
```

Until then, the value is in your project in plain text. Have git refuse such a commit, by running this once in each clone:

```sh
caravel init --hook
```

`caravel lint` reports it too, so also [run that in CI](projects.md#check-code-in-git-and-ci).

Write the text itself inside `caravel.encrypt("...")` or `caravel.encrypt([[...]])`. Anything else, such as a variable, is refused, as Caravel
could not replace it.

## Use a secret

When a manifest loads a data file with `require`, its secrets are still closed, and everything else in it can be used. `unseal()` opens all secrets in the
file, also those in tables inside it:

```lua,ignore
local data = require("data/web1")

print(data.port) -- works on every host

data.unseal() -- fails on a host that may not read the secrets
print(data.db_password) -- an ordinary string from here on
```

On a host that may not read them, the run stops at `unseal()`:

```text
failed: init.cvl:5: your key cannot open data/web1.cvl, which is for: web1
```

`unseal()` returns the same table, so you can also write `local data = require("data/web1").unseal()`. To call it again does nothing. It only opens
what this `require` returned: another profile that loads the same file has to call it too. What [`caravel.merge`](data.md) returns has an `unseal()` as well, for
everything that was merged.

If you forget it, reading the secret is an error, on every host. `caravel lint` finds it too:

```text
error: manifests/profile/app.cvl:7: db_password is a secret of data/web1.cvl that was not opened; call `unseal()` on what `require` returned
```

Code can also reach closed secrets in a list, such as `data.tokens[1]`, or in a loop over the whole table. It only gets an error when it uses one. There are two uses that Lua does
not notice: in `if data.tokens[1] then`, a closed secret counts as true, and `data.tokens[1] == "x"` is false. So call `unseal()` right after `require` in a profile that needs the secrets.

A data file can also be nothing but one secret, as in `return caravel.secret("...")`. Then `require("data/token").unseal()` returns the text. No value in a data
file can be called `unseal`.

## Access to secrets

Admins can read everything. For hosts, it depends on the file:

| File | Hosts that can read it |
|---|---|
| `data/web1.cvl`, and everything in `data/web1/` | `web1` |
| `data/common.cvl`, and everything in `data/common/` | all |
| any other file | those that you share it with |

This only counts for files that hold a secret, or that are encrypted as a whole. Every host has the whole project, and can `require` any data file and use the values in it that are not encrypted. Only [`unseal()`](#use-a-secret) needs the right key.

To share a file, name the hosts:

```sh
caravel secrets share data/smtp.cvl mail1 mail2
caravel secrets unshare data/smtp.cvl mail2
```

For a group of hosts, make a tag in `Caravel.toml`:

```toml
[tags]
web = ["web*"]
db = ["db1", "db2"]
```

In `"web*"`, the `*` stands for any text, so a new host `web7` is in the group by its name. Put `@` before the name of a tag:

```sh
caravel secrets share data/app.cvl @web
```

After you edit `[tags]`, run `caravel secrets rekey`. Tags are changed by hand, so the files are still encrypted for the hosts that a tag had before. `caravel lint` fails until
you do, and Caravel writes no new secret in any file. See [Apply changes made by hand](#apply-changes-made-by-hand).

To see the admins, and which hosts can read each file:

```sh
caravel secrets status
```

```text
admins: blackbeard, mary
hosts:  db1, web1, web2

data/app.cvl   web1, web2
data/web1.cvl  web1
```

It is best to give each host only what it needs. Somebody who breaks into a host has every secret that the host can read, and you have to change all of them.

## Add and remove admins and hosts

| Command | |
|---|---|
| `caravel secrets admin add NAME KEY` | This person can read and change everything |
| `caravel secrets admin remove NAME` | |
| `caravel secrets admin list` | |
| `caravel secrets host add NAME KEY` | This host can read its own files, and those shared with it |
| `caravel secrets host remove NAME` | |
| `caravel secrets host list` | |

Each of them shows what would change, and asks before it does anything:

```text
data/app.cvl                   + mary (admin)  (already: web1, web2)
data/web1.cvl                  + mary (admin)  (already: web1)

Go on? [y/N]
```

Then commit [`secrets.toml`](../reference/secrets-toml.md) and the data files together.

- **You can only give what you can read.** So a new admin cannot add themselves: they send their public key to somebody who is an admin already.
- **All or nothing.** If anything goes wrong, all files stay as they were.

### After you remove an admin or a host

```text
warning: web1 could read the secrets in these files, and can still open old versions of them, such as those in the history of git. Change the passwords and keys themselves:
  data/app.cvl
  data/web1.cvl
```

Change these passwords where they are used first, and then in the project. Encrypting them again does not help against somebody who has
read them already.

### Replace the key of a host

A host needs this if it was installed again, or has a new key for another reason. Until the project knows that key, a run on the host stops with `your key cannot open data/web1.cvl, which is for: web1`. On the host, this shows
its public key:

```sh
sudo caravel secrets key show --host
```

An admin then puts it in place of the old one, and pushes the change. `add` does not replace a key by itself, as it could be a mistake:

```sh
caravel secrets host add <hostname> <new public key> --replace
```

### When somebody breaks into a host

1. Cut the host off from the network, and remove its key from the git server, so that it cannot get the code any more.
2. Run `caravel secrets host remove web1`, which lists what it could read.
3. Change those passwords where they are used, and in the project with `caravel secrets edit`. Commit and push.
4. Set the machine up again from nothing, and [add its new key](#replace-the-key-of-a-host).

[Tutorial 7](tutorial-shared-secrets.md#step-5-somebody-broke-into-web2) goes through this with commands.

If somebody has the key of an admin, they can open every secret of the project, and often also log in to the servers and push code. Take the admin's SSH keys off the git server and all hosts first. Then run
`caravel secrets admin remove <name>`, change every secret that it lists, and look through the latest commits for what the admin did not write.

## Encrypted files

A private key or another file is encrypted as a whole. Its name ends in `.age`, and its folder says who can read it, as
[above](#access-to-secrets):

```sh
caravel secrets encrypt --to data/web1/web.key.age --file ~/web.key
```

```text
wrote data/web1/web.key.age
its secrets can be read by: web1
```

Delete the original, or keep it somewhere safe outside the project. Then use the encrypted one as the `source` of a `File`, which decrypts it:

```lua
caravel.core.File{
  path   = "/etc/ssl/private/web.key",
  source = "data/web1/web.key.age",
  owner  = "root",
  mode   = "0600",
}
```

`caravel secrets decrypt data/web1/web.key.age` prints it. To replace it, encrypt the new file to the same place.
An encrypted file cannot be inside a folder that is copied as a whole.

## Secrets in JSON, YAML and TOML

Only two kinds of file in a project can hold something encrypted: `.cvl` files, with `caravel.secret("...")`
around single values, and `.age` files, which are encrypted as a whole. A JSON, YAML or TOML file cannot
have encrypted values in it, as with eyaml or SOPS. `caravel lint` does not notice a password in such a
file either. What to do instead depends on what you have.

If a program wants a settings file with a password in it, encrypt only the password, in a data file:

```lua,ignore
-- data/web1.cvl
return {
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24..."),
}
```

Then write the settings as a table, and have Caravel turn it into text:

```lua,ignore
local data = require("data/web1")
data.unseal()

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

If most values are no secret and are in a YAML file already, you can leave them there. Put the secrets in a `.cvl`
file, and combine the two:

```lua,ignore
local plain = caravel.yaml.decode(caravel.read("data/shop.yaml"))
local data = caravel.merge(plain, require("data/web1"))
data.unseal()
```

Sometimes you are given a whole file, such as the JSON file with the credentials of a cloud account. If it only has
to be put in place, encrypt it as [a whole file](#encrypted-files), and use it as the `source` of a `File`.
`caravel.read` does not read `.age` files.

If you need single values from a document that is secret, encrypt its text as one value. In `caravel secrets edit`, put it
between `[[` and `]]`:

```lua,ignore
-- data/web1.cvl
return {
  account = caravel.encrypt([[
{ "user": "shop", "token": "d41d8cd98f00" }
]]),
}
```

It can also come from a file or a program, as [in a script](#secrets-in-scripts). This prints the text to put inside
`caravel.secret( )`:

```sh
caravel secrets encrypt --to data/web1.cvl < account.json
```

In the manifest, decode it:

```lua,ignore
local account = caravel.json.decode(require("data/web1").unseal().account)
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

## Secrets in output and reports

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
data.unseal()

caravel.core.File{
  path    = "/etc/shop/shop.conf",
  content = "password = " .. data.db_password .. "\n",
  owner   = "root",
  group   = "shop",
  mode    = "0640",
}
```

This is a safety net, not a guarantee. What the [functions in `caravel`](data.md#json-yaml-and-toml)
make from a secret is recognized, such as its base64 form, but not a copy that your own code changed.
A value with fewer than 4 characters is not hidden inside a longer text, as it would be found by chance nearly everywhere. A value such as `true` or `1234` is hidden, but so is
the same text in places that have nothing to do with the secret. This is why `caravel secrets` warns of values with fewer than 8 characters. A secret you
write to a file is in that file in plain text, so set its owner and mode. Keep secrets out
of facts and file names.

## Secrets in scripts

All commands work without a terminal. Those that change who can read something then need `--yes`. Without it, they print what would change, and exit with 1.

If there is no `data/web1.cvl` yet, this makes it, with a password that nobody ever sees:

```sh
echo "return { db_password = caravel.encrypt('$(openssl rand -hex 24)') }" > data/web1.cvl
caravel secrets encrypt data/web1.cvl
```

To put a value in a file that is there already, `encrypt --to` reads it from standard input, and prints the text for
`caravel.secret( )`:

```sh
pass show web1/db | caravel secrets encrypt --to data/web1.cvl
```

`--string TEXT` takes the value as an argument instead, and then it may stay in the history of your shell. `caravel secrets decrypt data/web1.cvl --string TEXT` is the way back: it prints the value of one encrypted text from that file. For a whole `.age` file,
`caravel secrets decrypt data/web1/web.key.age --out web.key` writes what is in it to a file that only you can read, and not to the screen.

What sets up your machines can make the key of a host before the host is there. `--key-file` puts it in another file:

```sh
caravel secrets key create --host --key-file web7.key | caravel secrets host add web7 - --yes
```

Bring `web7.key` to the machine as `/etc/caravel/key.txt`, with the owner `root` and mode `0600`, and delete the copy. To keep the key elsewhere on the
host, set `key_file` in its [settings](../reference/config-toml.md).

`caravel secrets key create` never replaces a key. If there is one, it prints the public half, so a script can run it every time. `caravel secrets key show`
only prints it.

In CI, `caravel lint` and `caravel validate` need no key. A job that changes secrets needs the key of an admin, which `--key-file` names.

## How secrets are stored

`secrets.toml` lists the admins, the hosts, and which files are shared. It only has public keys, so commit it:

```toml
[admins]
blackbeard = "age1..."
mary = "age1..."

[files]
"data/app.cvl" = ["@web"]
"data/smtp.cvl" = ["mail1"]

[hosts]
mail1 = "age1..."
web1 = "age1..."
web2 = "age1..."
```

Each data file with secrets begins with a call that Caravel writes:

```lua,ignore
caravel.unlock{
  key  = "YWdlLWVuY3J5cHRpb24...",
  hash = "9f2c41d07be3a8561c0d9e7f5a2b4c68",
}

return {
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24..."),
}
```

- `key` opens the secrets in this file. It is encrypted for everybody who can read the file.
- `hash` is of the list of these readers. Caravel compares it with `secrets.toml`, to see if the two still agree.

Leave it as it is. `caravel secrets edit` does not show it.

### Apply changes made by hand

The commands keep `secrets.toml` and the data files together. If you change one of them in another way, `caravel lint` says so:

```text
error: the readers of data/app.cvl do not match secrets.toml: run `caravel secrets rekey`
```

```sh
caravel secrets rekey
```

This encrypts every such file for the readers in `secrets.toml`. Until then, `caravel secrets edit` and `caravel secrets encrypt` write no secret in any file. `rekey` shows you
who can read each file before it asks. You need it after you

- edited `secrets.toml`, or `[tags]` in `Caravel.toml`;
- renamed a file with secrets, so that other hosts should read it;
- merged two branches that both changed who can read something. If git shows a conflict in `caravel.unlock`, keep the whole `caravel.unlock{ ... }` of one branch.
  If one of them removed a host or a person, that is the one to keep, as its secrets were encrypted with a new key. Otherwise, you can keep either. If `rekey` then says that a secret was encrypted for another key, use the one
  of the other branch. If git also shows a conflict in a `caravel.secret("...")`, take the whole file from one side, and make the other change again.

What is refused on the command line is an error in the file as well: two names with the same key, a host called `common`, or one with its domain in the name.
`caravel lint` also warns of a file in `[files]` that is not there.

`rekey` shows who can read each file afterward, but not who could before. If you took somebody out, change the passwords too.

## One key for all hosts

With one or two servers, you can use a single key. Make yours, add it as the admin, and copy `~/.config/caravel/key.txt` to each host as
`/etc/caravel/key.txt`, with the owner `root` and mode `0600`.

Whoever breaks into any of these hosts then has every secret. So use this only to try things out, and give each host a key of its own before you depend on
it. Then [replace](#replace-the-key-of-a-host) the key that you copied.

## Secrets in several projects

An admin can read everything in the project, and there is nothing in between. If two teams may not read each other's secrets, give each of them a project,
with its own `Caravel.toml` and `secrets.toml`. They can be folders in one repository.

- A host can be in several projects, with the same key.
- A tag only counts in its own project.
- A secret that two projects need has to be in both.

## Not FIPS validated

age uses X25519 and ChaCha20-Poly1305, and Caravel does not use FIPS-validated cryptography today. FIPS mode of the
system does not change that, and nothing warns you. If you handle controlled unclassified information (CUI) of the
government of the United States, ask your assessor or agency before you protect it with
`caravel secrets`. The same goes for a password that gives access to such information.

## Keys and quantum computers

Caravel uses age's classic keys. age also has post-quantum keys, but each public key is
about 2,000 characters, too long to manage by hand. Someone who records your repository
today might be able to break classic keys with a future quantum computer, so change
long-lived secrets from time to time.
