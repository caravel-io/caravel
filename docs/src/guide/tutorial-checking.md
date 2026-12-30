# Tutorial: Checking on your computer

You write a manifest, make the mistakes that people make, and see which of them your computer finds before the code goes anywhere. The [next
tutorial](tutorial-ci.md) has GitHub check every change in the same way.

It takes about 10 minutes. You need [Caravel](installation.md) and `git` on any computer. Nothing on it is changed. You should know
[resources](resources.md) and have some idea of [git](https://git-scm.com/book/en/v2/Getting-Started-What-is-Git%3F).

## Step 1: Check the code

Start an empty project:

```sh
caravel init website --bare
cd website
```

`--bare` writes only `Caravel.toml`, without any examples. Create `init.cvl` beside it:

**`init.cvl`**

```lua,ignore
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}

cvl.File{
  path    = "/var/www/html/index.html",
  contnet = "<h1>Welcome</h1>\n",
}

cvl.Service{
  name   = "nginx",
  ensure = "running",
  enable = true,
}
```

Check it:

```sh
caravel validate
```

```text
error: File /var/www/html/index.html at init.cvl:7: unknown field `contnet`, expected one of `path`, `ensure`, `content`, `source`, `sha256`, `template`, `vars`, `owner`, `group`, `mode`, `target`, `validate`, `sensitive`, `replace`, `purge`, `force`
```

The resource that starts on line 7 has a mistake: it says `contnet`. Change it to `content`, and check again:

```sh
caravel validate
```

```text
. is valid for laptop (this machine)
```

`caravel validate` runs your code, but does not look at the machine or change it. It needs no root.

It runs the code with the [facts](facts.md) of the computer that it is on. In code such as `if facts.os.family == "redhat" then`, it does not
get to the part for another system. Caravel finds a mistake there on a server with that system,
[before it changes anything](running-safely.md#mistakes-are-found-before-the-first-change).

## Step 2: Check before each commit

Put the project in git, and have git run a check before each commit. That is called a **hook**:

```sh
git init -q -b main
caravel init --hook
git add .
git commit -q -m "Set up the website"
```

```text
created .git/hooks/pre-commit
./ is valid
```

The last line is from the hook. Now delete the last line of `init.cvl`, the one with only `}`, and commit that:

```sh
git commit -a -m "Tidy up"
```

```text
error: syntax error: init.cvl:16: Expected identifier when parsing expression, got <eof>
```

There is no commit. Put the `}` back.

- The hook also refuses a [secret](secrets.md) that is not encrypted. Once a password is in git, it is hard to get out.
- It runs `caravel validate --no-run`, which reads the files but does not run them, so that the result is the same on every computer. It
  would not have found `contnet`. Run `caravel validate` yourself, or let [CI](tutorial-ci.md) do it.
- Git does not copy hooks. Everyone who works on the project runs `caravel init --hook` once, in their own copy.
- `git commit --no-verify` skips the hook.

## Step 3: Look at the server before you apply

No check on your computer knows what is on a server. On the server, this shows what would change, and changes nothing:

```sh
sudo caravel apply . --check --diff
```

```text
checking init.cvl on web1 (Debian 13, caravel 0.7.0)
--- /var/www/html/index.html
+++ /var/www/html/index.html
@@ -1,2 +1 @@
 <h1>Welcome</h1>
-<p>Ashore on Monday</p>
would change: File /var/www/html/index.html (content)
3 resources: 2 unchanged, 1 would change
```

Here somebody added a line to the page on the server itself, and your code would delete it. There is no mistake in the code, so it takes a person to
see that this matters. Read the diff before you apply. [Running safely](running-safely.md) has more about it.

## Which check finds what

| Mistake | Hook | `caravel validate` | [CI](tutorial-ci.md) | `--check --diff` |
|---|---|---|---|---|
| A missing `}` | yes | yes | yes | yes |
| A secret that is not encrypted | yes | yes | yes | only on a server that uses it |
| A misspelled parameter | no | yes | yes | yes |
| A value that is `nil`, in text or a template | no | yes | yes | yes |
| Code for another system that does not work | no | no | no | on a server with that system |
| A file that is not in git | a warning | no | yes | no |
| A folder that is not there on the server | no | no | no | yes |
| A change on the server that you would undo | no | no | no | if you read it |
| A wrong value, such as a mistake in the title | no | no | no | if you read it |

If you have a [Caravel server](../server/introduction.md), `caravel validate --server` checks the code [for all of your
hosts](../server/validate.md), and so also the code for other systems.
