# Secrets without a secrets server

The password of a database has to get to the database server. It should not get anywhere else.

The usual answer is another server, which keeps all passwords and hands them out. It works, and now you have one more machine that has to be up when a host needs a password, has to be guarded well, and has to find out who is asking.

Caravel has a different answer: put the password **in git**, where everybody can see it, and make sure that seeing it is of no use.

```lua,ignore
-- data/web1.cvl
return {
  db_password = caravel.secret("YWdlLWVuY3J5cHRpb24ub3JnL3YxCi0+IFgyNTUxOSBN..."),
}
```

Every host downloads the whole repository, with the secrets of all others. Only `web1` can do something with this line. If `db1` tries:

```text
error: your key cannot open data/web1.cvl, which is for: blackbeard, web1
```

## Who has which key

Each admin and each host has a pair of keys, made on their own machine. The private half never leaves it. The public half is in `secrets.toml`, in the repository:

```toml
[admins]
blackbeard = "age1z875ulpc0zqqvccuxvjf8pnfelj29hjtda4wjte9527d2dtk6y2sc0cvdu"

[hosts]
web1 = "age1440tf93q5ku00ynlmh079s92tm65j8jyukqyraqnwaq87fc3tgpsqcxps5"
```

A public key can only lock. So `blackbeard` can lock something for `web1` on their laptop, without a connection to it, also while `web1` is turned off.

Nobody is asked for anything when a secret is used. There is no server to be down: a host with the code and its key has all that it needs.

| Part | Where it is | Secret? |
|---|---|---|
| Private key of an admin | `~/.config/caravel/key.txt` on their own computer, mode `0600` | Yes. It opens every secret of the project |
| Private key of a host | `/etc/caravel/key.txt` on that host, mode `0600` | Yes. It opens the files that the host may read |
| Public keys, and who shares a file | `secrets.toml`, and `[tags]` in `Caravel.toml` | No |
| The key of each data file, encrypted for its readers | `caravel.unlock{ ... }` at the top of that file | No, as only the readers can open it |
| Encrypted values | `caravel.secret("...")` in `.cvl` files, and `.age` files | No |

No command prints a private key, and Caravel sends none anywhere. `caravel-server` has no part in this either.

## A thousand hosts and one password

A password for the mail server is needed on every host. To lock it for a thousand of them, the simple way is a thousand copies, each for one key. That was how Caravel did it at first. A short password then took more than a hundred thousand characters, and each new host
changed every one of them.

Now there is a key in between:

1. Each data file has one key of its own, an age key that Caravel makes. Every `caravel.secret("...")` in the file is encrypted for it.
2. That key is itself encrypted, once for the public key of each reader, and put in `caravel.unlock` at the top of the file.
3. A host opens the key of the file with its own private key, and then the values with the key of the file.

```text
private key of web1 --------+                                         +--> caravel.secret("...")
                            +--> key of the file (caravel.unlock) ----+
private key of blackbeard --+                                         +--> caravel.secret("...")
```

So a value has the same length for one reader and for a thousand. Only `key` in `caravel.unlock` grows, by about 130 characters for each. An `.age` file has no key of its
own: it is encrypted as a whole, for each of its readers directly.

The encryption is that of [age](https://age-encryption.org), with nothing of our own added. If Caravel disappeared tomorrow, `age` and your key could still open everything. It encrypts with X25519 and ChaCha20-Poly1305. A value that was damaged or changed does not open at all.

A new reader changes only `caravel.unlock`. The values stay the same.

When a reader is taken away, the file gets a new key, and all its values are encrypted again. Otherwise, somebody who kept the old key could read what is written next.

`hash` is a checksum of the public keys of all readers. It protects nothing. With it, `caravel lint` can tell without any key that a file is encrypted for others than
`secrets.toml` says.

## Who is trusted

Whoever can write to the repository is trusted. They decide what runs on your hosts as root, so they could have a host print its secrets. Encryption is there so that the
values can be in the repository, and in every copy of it, without everybody who sees one being able to read them.

So Caravel does not try to protect `secrets.toml` from somebody who can write to the repository. They could put their own public key in it, and wait until an admin encrypts for it.
Protect the branch that your hosts apply, and look at changes of `secrets.toml` when you review. To merge a change is to write, too. A host needs to read the repository, and
should never be able to write to it.

Without a key that opens a file, nobody can give access to it, so a new line in `secrets.toml` alone opens nothing.

## From the editor to the host

| Step | Where the secret is in plain text |
|---|---|
| You write `caravel.encrypt("...")` in your own editor | In your project, until you run `caravel secrets encrypt` |
| You use `caravel secrets edit` instead | In a folder that only you can enter, in memory (`/dev/shm`) where the system has that. It is deleted when the editor closes |
| `git commit`, `git push`, and the checkout on the host | Nowhere |
| `caravel lint` and `caravel validate` | Nowhere. They do not open secrets, and need no key |
| `caravel apply`, or the agent | In the memory of Caravel, once the code reaches the value |
| A program that Caravel runs with it | In what the program was given. If that is an argument, other users of the host may see it in `ps` |
| A file that holds it | In that file, with the owner and mode that you set |
| [`caravel history`](history.md) | In old versions of such a file, which only root can read |

The output and the run report have `(secret)` in its place, so `caravel-server` gets it from neither. Under [Secrets in output and reports](secrets.md#secrets-in-output-and-reports), the [Secrets](secrets.md) guide has the
exact rules.

## Who can do what

| Who | Can | Cannot |
|---|---|---|
| Anyone who can read the repository | See the names of files and values, the readers of each file, and roughly how long a secret is | Read a secret |
| Anyone who can write to the repository | Decide what hosts do as root, and so get at the secrets that these hosts can read | |
| `root` on a host | Read what that host can read, also in old commits | Read the secrets of other hosts, unless they are shared with this one |
| Another user on a host | See what a program or a file shows them | Read the key, or use it |
| An admin | Read and change everything, and give access to others | |
| Whoever controls `caravel-server` | Run commands as root on the hosts that take them, and so read what these hosts can read | Read secrets of a host with `orchestration = false` |

## What is up to you

- **Old versions.** Whoever could read a secret once can read it in the history of the repository for as long as they have the key. Removing
  a host or a person does not change that, so change the passwords themselves.
- **A lost key.** There is no other way in. If all admins lose theirs, the secrets can only be entered again.
- **A stolen key.** The key files have no password. Whoever can read the file has the key.
- **Your own code.** What code does with a value, such as turning it around or writing it to a file that everyone can read, is up to the code. Caravel
  hides what it recognizes.
- **Secrets outside `.cvl` and `.age` files.** `caravel lint` does not notice a password in a YAML file, a template, or in a `.cvl` file
  without `caravel.encrypt("...")` around it.
- **Quantum computers and FIPS.** See the [Secrets](secrets.md) guide, under [Keys and quantum computers](secrets.md#keys-and-quantum-computers) and
  [Not FIPS validated](secrets.md#not-fips-validated).
