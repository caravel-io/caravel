# Checking code for all hosts

By itself, `caravel validate` finds what is wrong on every host, and [nothing that depends on the host](../guide/projects.md#validating). With `--server`,
it takes the facts of your hosts from the server, and checks for each of them that everything works in the manifest that its agent applies. That finds a
missing data file for one host, and mistakes in code that is only for some, such as those with another system than your computer. The code runs on your computer, and
the server does not get to see it.

You need an access token. On the server, make one for each person and for each CI:

```sh
sudo caravel-server tokens add anne-laptop --facts
```

```text
added anne-laptop, which may read facts until 2027-12-28 09:14; this is the only time that it is shown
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
error: web1, web2: manifests/profile/web.cvl:2: File: unknown field `pth`
```

`--hosts web1,db*` checks only these hosts. `*` stands for any characters. Use it if some hosts of the server belong to another project. A host whose agent
applies a manifest that is not in this project is an error.

To check hosts with another manifest than their own, such as before you give them another role, name it:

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

The runner must be able to reach port 9140 of the server. Those of GitHub usually cannot, if the server is in your own network. Then leave the plain `caravel validate` in
CI, and run the full check on your own computer before you merge.

[Access tokens](access.md#access-tokens) has what a token may do, how long it works, and how to end one. The token has the fingerprint of the CA
in it, so `validate` knows whether it talks to your server before it sends the token. The same token also downloads
the [modules on the server](modules.md) that the project uses.
