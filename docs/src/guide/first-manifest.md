# Your first manifest

This takes five minutes, changes one file in `/tmp` and does not need root. You can do it on any machine that has Caravel, also on your own computer.

Make a file called `hello.cvl` with this in it. Manifests always end in `.cvl`.

```lua
caravel.core.File{
  path    = "/tmp/hello",
  content = "Ahoy!\n",
}
```

This declares one **resource**: there should be a file at `/tmp/hello` with that content.
`\n` ends the line. You say what you want, not the steps to get there.

## Preview a manifest

`--check` shows what would change without changing anything, and `--diff` shows how file
contents would differ. Run this in the directory holding `hello.cvl`:

```sh
caravel apply hello.cvl --check --diff
```

```text
checking hello.cvl on web1 (Debian 13, caravel 0.9.0)
--- /tmp/hello
+++ /tmp/hello
@@ -0,0 +1 @@
+Ahoy!
would change: File /tmp/hello (created)
1 resource: 1 would change
```

The first line says what Caravel does, `checking` or `applying`, on which host, and with which version. Yours has the name
of your machine.

In a diff, lines starting with `+` would be added and lines starting with `-` removed. The
line after it says what would change: the file would be created, as it does not exist yet.

(Output is shortened in this book: the real summary line also shows the time taken.)

## Apply a manifest

```sh
caravel apply hello.cvl
```

```text
applying hello.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /tmp/hello (created)
1 resource: 1 changed
```

Look at the result with `cat /tmp/hello`. Then run the same command again:

```text
applying hello.cvl on web1 (Debian 13, caravel 0.9.0)
1 resource: 1 unchanged, 0 changed
```

Nothing changed, because the host already matches the manifest. Aim for this in every
manifest you write: apply it as often as you like, and it only acts when something is
wrong.

## Repair a file that was changed

Change the file behind Caravel's back, then apply again:

```sh
echo "Who goes there?" > /tmp/hello
caravel apply hello.cvl --diff
```

```text
applying hello.cvl on web1 (Debian 13, caravel 0.9.0)
--- /tmp/hello
+++ /tmp/hello
@@ -1 +1 @@
-Who goes there?
+Ahoy!
changed: File /tmp/hello (content)
1 resource: 1 changed
```

Caravel noticed the difference and put the file back. The words in brackets are what was
different.

## Clean up

Taking a resource out of a manifest does **not** undo it: Caravel then simply stops looking
at that file. To remove something, say so. Change `hello.cvl` to this and apply it:

```lua
caravel.core.File{
  path   = "/tmp/hello",
  ensure = "absent",
}
```

## Permissions and sudo

Caravel can only do what the user running it may do. Writing to `/etc`, installing
packages and managing services need root, so for those use `sudo caravel apply`.

## Code on the command line

For something small, you can leave out the file and give the code itself, with `-e` or `--execute`:

```sh
caravel apply --check -e 'caravel.core.File{
  path    = "/tmp/hello",
  content = "Ahoy!\n",
}'
caravel apply -e 'print(facts.os.name)'
```

The [Running safely](running-safely.md) guide has more about it, under [Code on the command line](running-safely.md#code-on-the-command-line).

Next: [The Caravel guide](caravel-guide.md), eight tutorials that take you from one server to several. If you like, [set up your editor](editor.md)
first, so that it helps you while you type.
