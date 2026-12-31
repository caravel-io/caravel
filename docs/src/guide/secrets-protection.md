# How secrets are protected

**Learn:** tutorials [3](tutorial-secrets.md) and [7](tutorial-shared-secrets.md) · **Use:** [Data and secrets](secrets.md)

This page describes what happens to a secret on its way from your
editor to a host, who could read it where, and what Caravel does not protect against.

## The parts

| Part | Where it is | Secret? |
|---|---|---|
| Private key of a person | `~/.config/caravel/key.txt` on their own computer, mode `0600` | Yes. A global key opens every secret of the project |
| Private key of a host | `/etc/caravel/key.txt` on that host, mode `0600` | Yes. It opens the files that the host may read |
| Public keys of people, hosts and files, and who should be able to read what | `[tags]` and `[secrets]` in `Caravel.toml` | No, but it decides who gets access |
| Private key of each file with secrets, encrypted for each of its readers | `secrets.lock` | No, as only the readers can open it. But nobody can open the secrets without it |
| Encrypted values | `caravel.secret("...")` in `.cvl` files, and `.age` files | No |

Private keys of people and hosts are made on the machine that uses them. No command prints one, and Caravel sends none anywhere. `caravel-server` has no part in this: it
never gets a key, and secrets work without it.

## Encryption

Caravel uses the [age](https://age-encryption.org) format, by its implementation in Rust:

1. Each file with secrets has a key pair. The public half is in `[secrets.keys]`, and the private half in `secrets.lock`, encrypted once for each reader with their public
   key (X25519).
2. Each value gets a new random key of its own, and is encrypted with it (ChaCha20-Poly1305). That key is encrypted with the public key of the file.
3. The name of the file, such as `data/web1.cvl`, is encrypted together with the value, and with the private key of the file.

A reader opens the private key of the file with their own, and then the values. So a new reader only needs the key of the file, and a value has the same length for
one reader and for a thousand. To encrypt, the public key of the file is enough.

When a reader is taken away, the file gets a new key pair, and all its values are encrypted again. The old key, which that reader may have kept, does not open them.

A value that was damaged or changed does not open at all.
A value that is found in another file than the one it was encrypted for is refused, with this message:

```text
error: data/web2.cvl holds a secret that was encrypted for "data/web1.cvl". If you moved it, enter it again; if you did not, someone may be trying to give it to the wrong host
```

Without it, somebody who can write to the repository could copy a secret of `web1` into the file of a host that they control, and
wait for that host to read it.

## Who gives access

Anybody can add a key to `Caravel.toml`, but only `caravel secrets rekey` gives it access, and that takes somebody who can open the files. So a line that came in unnoticed
opens nothing, and `rekey` shows it before it does anything.

`secrets.lock` also has the public keys that were applied, and each line of a reader in it has a seal (HMAC-SHA256, with the private key of the file), which only somebody who can open the
file could make. So nobody can write a line into the lock that makes a new reader look like one that was there before.

One case is left to your review. Encrypting takes no private key, so it cannot check these seals. If somebody adds their key to `Caravel.toml` **and** to the lists at the top of
`secrets.lock`, files with secrets that are made after that are encrypted for them too, until the next `rekey` shows them as new. The commands that encrypt print who can read the file.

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

The output and the run report have `(secret)` in its place, so `caravel-server` gets it from neither. [What Caravel hides](secrets.md#what-caravel-hides) has the
exact rules.

## Who can do what

| Who | Can | Cannot |
|---|---|---|
| Anyone who can read the repository | See the names of files and values, the readers of each file, and roughly how long a secret is | Read a secret |
| Anyone who can write to the repository | Replace a secret with a value of their own, as public keys are enough to encrypt. Add their key to `Caravel.toml`, which gives access once somebody with a global key runs `rekey` and agrees | Read a secret that is there, or give themselves access to it |
| `root` on a host | Read what that host can read, also in old commits | Read the secrets of other hosts, unless they are shared with this one |
| Another user on a host | See what a program or a file shows them | Read the key, or use it |
| Whoever has a global key | Read and change everything, and give access to others | |
| Whoever controls `caravel-server` | Run commands as root on the hosts that take them, and so read what these hosts can read | Read secrets of a host with `orchestration = false` |

Whoever can write to the repository also decides what the hosts do, as they apply its code as root. **So protect the branch that your
hosts apply**, and review every change of `Caravel.toml`.

A damaged or forged `secrets.lock` can lock people out, which git undoes. It can also hide that somebody still has access who was taken away, as only the lock says who
has a key. It gives nobody the key of a file that is there.

## What it does not protect against

- **Old versions.** Whoever could read a secret once can read it in the history of the repository for as long as they have the key. Removing
  a host or a person does not change that, so change the passwords themselves.
- **A lost key.** There is no other way in. If all global keys are lost, or `secrets.lock` is, the secrets can only be entered again.
- **A stolen key.** The key files have no password. Whoever can read the file has the key.
- **Your own code.** What code does with a value, such as turning it around or writing it to a file that everyone can read, is up to the code. Caravel
  hides what it recognizes.
- **Secrets outside `.cvl` and `.age` files.** `caravel lint` does not notice a password in a YAML file, a template, or in a `.cvl` file
  without `caravel.encrypt("...")` around it.
- **Quantum computers and FIPS.** See [Keys and quantum computers](secrets.md#keys-and-quantum-computers) and
  [Not FIPS validated](secrets.md#not-fips-validated).
