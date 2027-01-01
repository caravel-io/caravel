# Accounts and the audit log

The commands of `caravel-server` need root on the server. Accounts are for the [web GUI](web.md). Access tokens are for
[checking code](validate.md), [publishing modules](modules.md) and [running commands](commands.md) from other computers.

## Admins and viewers

`caravel-server init` makes the account `admin`, and prints a link to choose its password. Add everyone else on the server:

```sh
sudo caravel-server admins add blackbeard
```

```text
added blackbeard
blackbeard can set a password here, once and within a day:
  https://caravel.example.org:9141/welcome/5b0e...
the browser warns about the certificate, which has this SHA-256 fingerprint:
  3E:9A:51:...
```

Give the link to that person only, as whoever opens it first can choose the password. It needs at least 15
characters. If the link says that it does not work, someone may have used it: `admins reset` makes a new one, and shuts
out whoever has signed in.

There are two roles:

| | `admin` | `viewer` |
|---|---|---|
| See hosts, their facts and runs, and modules | yes | yes |
| See when a command ran, who sent it, on which hosts, and how it ended | yes | yes |
| See the text of a command, and its output | yes | no |
| [Run commands](web.md#commands) on hosts, and cancel them | yes, as root on every host | no |
| Approve and refuse hosts | yes | no |
| See the audit log | yes | no |

**An admin is root on every host that takes commands**, and so is whoever has their password. Give this role only to people who may be root everywhere. `admin` is the role unless you say otherwise:

```sh
sudo caravel-server admins add mary --role viewer
```

`caravel-server admins` lists everyone. `admins remove mary` removes someone, and `admins reset blackbeard` is for a password
that was forgotten or that others know. Both sign the person out at once, cancel the commands that they sent from the web GUI and that still wait, and stop those that run. To change a role, remove the person and add
them again.

People can also sign in with [the accounts of your organization](oidc.md), and then need none here. The provider then decides about their role, and `admins remove` signs them out, but
does not keep them from signing in again.

How long a session lasts can be set: see [The web GUI](web.md), under [How long a session lasts](web.md#how-long-a-session-lasts).

## Access tokens

An access token lets a person or a program do some things on the server from another computer. It belongs to an account, which has to be there first. Make it on
the server:

```sh
sudo caravel-server tokens add laptop --user blackbeard --facts
```

Or make it yourself in the web GUI: click your name at the top right, and then "New token". There you check what it may do, and choose how long it works. `*` stands for all hosts or modules. Without `--user`, it belongs to the account `admin`.

It can do what you said when you made it, and nothing else:

| Option of `tokens add` | What the token may do |
|---|---|
| `--facts` | Read the facts of all hosts that have joined, including custom facts. For [`caravel validate`](validate.md) |
| `--facts='web*,db1'` | The same, only for these hosts |
| `--publish web` | Publish new versions of this module. It cannot replace or remove one |
| `--command 'web*,db1'` | [Run commands](commands.md#run-commands-from-your-own-computer) on these hosts, as root. `--command '*'` is all of them |

At least one is needed, and one token can have several. `*` stands for any characters. Write `--facts=` with `=` in front of
names. Every token can also download all [modules](modules.md) of the server.

A token works for a year, and one with `--command` for 30 days, or as long as `--for 90d` says. With `--for forever`, it has no end. `caravel-server tokens` lists them with their rights and the last time each was
used. `caravel-server tokens remove laptop --user blackbeard` ends one at once. The rights of a token cannot be changed: make a new one. Make one for each computer and each
CI, with only what it needs, so that you can end one without the others.

A token never may do more than the account that it belongs to. Tokens of a viewer can only read facts, and it takes an admin to have one that publishes modules or runs commands. Removing an account or
resetting its password ends all its tokens. If somebody at the [provider](oidc.md) is no admin any more, the tokens that need one end at their next sign-in, or while they are signed in. The server does not notice
that somebody left the organization if they never sign in again, so remove their account then, or set `tokens_need_sign_in`:

| Setting [below `[web.oidc]`](../reference/server-toml.md) | The access tokens of people from the provider pause |
|---|---|
| `pause_tokens = true` | When the provider refuses somebody who is signed in, such as after their account was disabled |
| `tokens_need_sign_in = "30d"` | When they did not sign in for 30 days, and also when the provider refuses them |

Both are off unless you set them, and can be used together. The tokens of people from a provider that is [not in the settings any more](oidc.md#how-long-a-session-lasts) are always paused. Nothing is deleted: the tokens work again once their owner has signed in. Commands that were sent with a paused token end. Tokens of
local accounts never pause. The provider does not tell the server why it refuses somebody, so a new password there can pause tokens too.

## The audit log

The server writes down what admins do: who, when, what, and to which host. That includes every [command](commands.md) for hosts. It also writes down
what happens without an admin:

| Entry | When |
|---|---|
| `join`, `ask to join` | A host joined with the pre-shared key, or waits for an admin |
| `use wrong psk` | Somebody tried to join with a key that is not right |
| `renew certificate` | A host got a new certificate |
| `share identity` | Two machines use the identity of one host, as after a disk was copied |
| `change version` | A host reports another version of Caravel than before |
| `sign in`, `sign out`, `fail to sign in` | People in the web GUI. The name is only there if it is that of an account |
| `read facts`, `use wrong token` | Access tokens |
| `start server` | The server started, with its version |

Runs of hosts are not in it. They are on the pages Hosts and Changes.

```sh
sudo caravel-server audit
```

```text
2026-12-28 09:14  blackbeard, command line: show psk
2026-12-28 09:31  blackbeard, command line: approve host web2, fingerprint 27ca-90b1-4f0e-8d36-55ab-c7f2-1e08-6d9b
2026-12-28 10:02  mary, command line: remove host db3, fingerprint 81d0-3c4e-77aa-02b9-e6f1-5a5b-c43d-90e7
```

It shows the newest 50 entries, or more with `--lines 500`. `--output json` is for scripts. The name is that of the
person who logged in, also after `sudo`. If the system does not record logins, it is the user that `sudo` was called by.

As the log is never shortened, what happens without an admin has a limit: 100 entries a day of each kind for each host, account or token, and 100 a day for all
strangers together. The last one says that there was more. The journal of the service has all of it, apart from tries with a wrong token.

No command changes or deletes entries, and nothing removes old ones. Root on the server, and the user
`caravel-server`, can still change the database itself. If you need a log that even they cannot change, copy the entries
to another machine regularly.
