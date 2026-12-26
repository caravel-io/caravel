# Your first manifest

This takes five minutes, changes one file in `/tmp` and does not need root.

Make a file called `hello.cvl` with this in it. Manifests always end in `.cvl`.

```lua
caravel.core.File{
  path = "/tmp/hello",
  content = "Ahoy!\n",
}
```

This declares one **resource**: there should be a file at `/tmp/hello` with that content.
`\n` ends the line. You say what you want, not the steps to get there.

## Preview it

`--check` shows what would change without changing anything, and `--diff` shows how file
contents would differ. Run this in the directory holding `hello.cvl`:

```sh
caravel apply hello.cvl --check --diff
```

```text
--- /tmp/hello
+++ /tmp/hello
@@ -0,0 +1 @@
+Ahoy!
would change: File /tmp/hello (ensure, content)
1 resources: 0 unchanged, 0 changed, 1 would change, 0 failed
```

In a diff, lines starting with `+` would be added and lines starting with `-` removed. The
words in brackets are what differs: `ensure` means the file does not exist yet.

(Output is shortened in this book: the real summary line also shows the time taken. You
may also see warnings about facts your machine cannot provide, which are harmless here.)

## Apply it

```sh
caravel apply hello.cvl
```

```text
changed: File /tmp/hello (ensure, content)
1 resources: 0 unchanged, 1 changed, 0 would change, 0 failed
```

Look at the result with `cat /tmp/hello`. Then run the same command again:

```text
1 resources: 1 unchanged, 0 changed, 0 would change, 0 failed
```

Nothing changed, because the host already matches the manifest. Aim for this in every
manifest you write: apply it as often as you like, and it only acts when something is
wrong.

## Let it repair something

Change the file behind Caravel's back, then apply again:

```sh
echo "Who goes there?" > /tmp/hello
caravel apply hello.cvl --diff
```

```text
--- /tmp/hello
+++ /tmp/hello
@@ -1 +1 @@
-Who goes there?
+Ahoy!
changed: File /tmp/hello (content)
1 resources: 0 unchanged, 1 changed, 0 would change, 0 failed
```

Caravel noticed the difference and put the file back.

## Clean up

Taking a resource out of a manifest does **not** undo it: Caravel then simply stops looking
at that file. To remove something, say so. Change `hello.cvl` to this and apply it:

```lua
caravel.core.File{
  path = "/tmp/hello",
  ensure = "absent",
}
```

## Permissions

Caravel can only do what the user running it may do. Writing to `/etc`, installing
packages and managing services need root, so for those use `sudo caravel apply`.

Next: [set up your editor](editor.md), or go straight to
[the manifest language](language.md) and then [Tutorial 1](tutorial.md).
