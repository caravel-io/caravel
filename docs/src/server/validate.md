# Checking code for all hosts

`caravel validate` runs your code without changing anything, with the facts of the computer that it runs on. With `--server`,
it takes the facts of your hosts from the server, so you find out whether the code is valid for each of them. The code
runs on your computer, and the server does not get to see it.

You need an access token. On the server, make one for each person and for each CI:

```sh
sudo caravel-server tokens add ada-laptop --facts
```

```text
added ada-laptop, which works until 2027-12-28 09:14; this is the only time that it is shown
cvlt1-9c1e52d07b7a0f43e8c261fd3a90b514-6b7f...
```

On your computer, save it as `~/.config/caravel/token`, and make sure that only you can read it:

```sh
chmod 600 ~/.config/caravel/token
```

Then, in your project:

```sh
caravel validate --server caravel.example.org
```

```text
. is valid for db1, web1, web2
```

Hosts for which the same thing is wrong are shown together:

```text
error: web1, web2: init.cvl:2: File: unknown field `pth`
```

`--hosts web1,db*` checks only these hosts. `*` stands for any characters. If your manifests are per role, name the
manifest and the hosts that use it:

```sh
caravel validate manifests/role/web.cvl --server caravel.example.org --hosts 'web*'
```

The facts are those of the last report of each host, so they can be some time old. A host that has not sent a report yet
is left out, and a line says so. The names that are shown are those that the hosts have on the server.

In CI, keep the token as a secret of the CI, and pass it on standard input:

```sh
printf '%s' "$CARAVEL_TOKEN" \
  | caravel validate --server caravel.example.org --token-file -
```

The runner must be able to reach port 9140 of the server.

A token can read the facts of all hosts that have joined, including custom facts, and nothing else. It works for a year, or as
long as `--for 90d` says. `caravel-server tokens` lists them, with the last time each was used, and
`caravel-server tokens remove ada-laptop` ends one at once. The token has the fingerprint of the CA in it, so `validate`
knows whether it talks to your server before it sends the token.
