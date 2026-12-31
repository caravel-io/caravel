# How secrets are protected

**Learn:** tutorials [3](tutorial-secrets.md) and [7](tutorial-shared-secrets.md) · **Use:** [Data and secrets](secrets.md)

This page describes what happens to a secret on its way from your
editor to a host, who could read it where, and what Caravel does not protect against.

## The parts

| Part | Where it is | Secret? |
|---|---|---|
| Private key of an admin | `~/.config/caravel/key.txt` on their own computer, mode `0600` | Yes. It opens every secret of the project |
| Private key of a host | `/etc/caravel/key.txt` on that host, mode `0600` | Yes. It opens the secrets of that host |
| Public keys, and who can read what | `[secrets]` in `Caravel.toml` | No, but it decides who gets access |
| Encrypted values | `caravel.secret("...")` in `.cvl` files, and `.age` files | No |
| `secrets.lock` | In the project | No. It only notes for whom each file was last encrypted |

Private keys are made on the machine that uses them. No command prints one, and Caravel sends none anywhere. `caravel-server` has no part in this: it
never gets a key, and secrets work without it.

## Encryption

Caravel uses the [age](https://age-encryption.org) format, by its implementation in Rust:

1. Each value gets a new random key of its own, and is encrypted with it (ChaCha20-Poly1305).
2. That key is encrypted once for each reader, with their public key (X25519). This is why a value grows with the number of readers.
3. The name of the file, such as `data/web1.cvl`, is encrypted together with the value.

A reader opens their copy of the key in step 2, and with it the value. A value that was damaged or changed does not open at all.
A value that is found in another file than the one it was encrypted for is refused, with this message:

```text
error: data/web2.cvl holds a secret that was encrypted for "data/web1.cvl". If you moved it, enter it again; if you did not, someone may be trying to give it to the wrong host
```

Without it, somebody who can write to the repository could copy a secret of `web1` into the file of a host that they control, and
wait for an admin to encrypt it for that host.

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
| Anyone who can write to the repository | Replace a secret with a value of their own, as public keys are enough to encrypt. Add their key to `Caravel.toml`, which gives access once an admin runs `sync` and agrees | Read a secret, or give themselves access without an admin |
| `root` on a host | Read what that host can read, also in old commits | Read the secrets of other hosts, unless they are shared with this one |
| Another user on a host | See what a program or a file shows them | Read the key, or use it |
| An admin of the project | Read and change everything | |
| Whoever controls `caravel-server` | Run commands as root on the hosts that take them, and so read what these hosts can read | Read secrets of a host with `orchestration = false` |

Whoever can write to the repository also decides what the hosts do, as they apply its code as root. **So protect the branch that your
hosts apply**, and review every change of `Caravel.toml`.

`secrets.lock` gives nobody access. If somebody forges it, `caravel secrets sync` may not notice that a file is out of date, but
nothing is ever encrypted for a key that is only in the lock.

## What it does not protect against

- **Old versions.** Whoever could read a secret once can read it in the history of the repository for as long as they have the key. Removing
  a host or an admin does not change that, so change the passwords themselves.
- **A lost key.** There is no other way in. If the keys of all admins are lost, the secrets can only be entered again.
- **A stolen key.** The key files have no password. Whoever can read the file has the key.
- **Your own code.** What code does with a value, such as turning it around or writing it to a file that everyone can read, is up to the code. Caravel
  hides what it recognizes.
- **Secrets outside `.cvl` and `.age` files.** `caravel lint` does not notice a password in a YAML file, a template, or in a `.cvl` file
  without `caravel.encrypt("...")` around it.
- **Quantum computers and FIPS.** See [Keys and quantum computers](secrets.md#keys-and-quantum-computers) and
  [Not FIPS validated](secrets.md#not-fips-validated).
