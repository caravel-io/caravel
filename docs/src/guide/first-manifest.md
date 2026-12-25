# Your first manifest

Make a file called `hello.cvl`. Manifests always end in `.cvl`.

```lua
caravel.core.File{
  path = "/tmp/hello",
  content = "Ahoy!\n",
}
```

This declares one **resource**: there should be a file at `/tmp/hello` with that content.
You say what you want, not the steps to get there.

## Preview it

`--check` shows what would change without changing anything, and `--diff` shows how file
contents would differ:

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

## Apply it

```sh
caravel apply hello.cvl
```

```text
changed: File /tmp/hello (ensure, content)
1 resources: 0 unchanged, 1 changed, 0 would change, 0 failed
```

Now run the same command again:

```text
1 resources: 1 unchanged, 0 changed, 0 would change, 0 failed
```

Nothing changed, because the host already matches the manifest. This is the property to
aim for: a manifest you can apply over and over, which only acts when something is wrong.
Try editing `/tmp/hello` by hand and applying once more.

(Output is shortened here: the real summary line also shows the time taken, and you may
see warnings about facts your machine cannot provide.)

## Permissions

Caravel does what the user running it may do. Writing to `/etc`, installing packages or
managing services needs root: use `sudo caravel apply`.
