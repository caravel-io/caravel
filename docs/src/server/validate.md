# Checking code for all hosts

[`caravel lint`](../guide/linting.md#find-mistakes-with-caravel-lint) finds what is wrong on every host. `caravel validate` takes the facts of your hosts from the server, and checks for
each of them that everything works in the manifest that its agent applies. That finds a missing data file for one host, and mistakes in code that is only for
some, such as those with another system than your computer. The code runs on your computer, and the server does not get to see it.

Name the server in the `Caravel.toml` of your project:

```toml
[server]
host = "caravel.example.org"
```

Everyone who can read the repository can read this name. To leave it out, use the option `--server caravel.example.org` each time.

You need an access token. Make one [in the web GUI](access.md#access-tokens), or on the server:

```sh
sudo caravel-server tokens add laptop --user blackbeard --facts
```

```text
added laptop for blackbeard, which may read facts until 2027-12-28 09:14; this is the only time that it is shown
cvlt1-9c1e52d07b7a0f43e8c261fd3a90b514-6b7f...
```

On your computer, save it as `~/.config/caravel/token`, and make sure that only you can read it:

```sh
chmod 600 ~/.config/caravel/token
```

Then, in your project:

```sh
caravel validate
```

```text
validating tortuga for 3 hosts of caravel.example.org:9140
3 hosts are valid in 210 ms
```

`--verbose` also lists the hosts, with the manifest of each.

Hosts for which the same thing is wrong are shown together:

```text
validating tortuga for 3 hosts of caravel.example.org:9140
error: web1, web2: manifests/profile/web.cvl:2: this needs a certificate
failed: 2 of 3 hosts, 1 error in 205 ms
```

`--hosts 'web1,db*'` checks only these hosts. `*` stands for any characters. Use it if some hosts of the server belong to another project: a host whose agent
applies a manifest that is not in this project is an error. A host whose agent applies no manifest from a repository is checked with `init.cvl`, or left out if
there is none.

If you name a manifest, it is checked for the hosts whose agents apply it. With `--hosts`, it is checked for these, whatever they apply, such as before you
give them another role:

```sh
caravel validate manifests/role/web.cvl
caravel validate manifests/role/web.cvl --hosts 'db*'
```

If the server cannot be reached, or refuses the token, `caravel validate` fails. `caravel lint` needs no server.

On a host whose agent applies a manifest of the project that you are in, `caravel validate` checks only that host, with its own facts. `--hosts '*'` checks all of them there too.

The facts are those of the last report of each host, so they can be some time old. A host that has not sent a report yet
is left out, and a line says so. The names that are shown are those that the hosts have on the server.

In CI, keep the token as a secret of the CI, and pass it on standard input:

```sh
printf '%s' "$CARAVEL_TOKEN" \
  | caravel validate --token-file -
```

The runner must be able to reach port 9140 of the server. Those of GitHub usually cannot, if the server is in your own network. Then use `caravel lint` in
CI, and run `caravel validate` on your own computer before you merge.

[Access tokens](access.md#access-tokens) has what a token may do, how long it works, and how to end one. The token has the fingerprint of the CA
in it, so `validate` knows whether it talks to your server before it sends the token. The same token also downloads
the [modules on the server](modules.md) that the project uses.
