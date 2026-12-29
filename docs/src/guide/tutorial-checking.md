# Tutorial: Checking changes before they reach your servers

You have a small website on two servers. `web1` has Debian. `web2` was supposed to have Debian too, but whoever installed it took the
wrong image, so it has Rocky Linux. It works, and nobody wants to do it again. From now on, one manifest has to work on both.

In this tutorial you write that manifest, and make the mistakes that people make. You see which of them `caravel validate`, a git hook
and CI find before the code is on a server, and which ones you only find on the server itself, and how to do that without harm.

It takes about 20 minutes. You need to know [resources](resources.md) and have some idea of
[git](https://git-scm.com/book/en/v2/Getting-Started-What-is-Git%3F). No other tutorial is needed
first.

## Before you start

Use a machine you can throw away, such as
[a container to practice in](installation.md#in-a-container-to-practice), which has everything you
need. On another machine, you need Debian or Ubuntu, `git`, `curl` and [Caravel](installation.md). Work as
root.

This one machine is both your own computer, where you write the code, and the server `web1`, where you apply it in the last step. You
need no machine for `web2`: this page shows what happens there. Check that yours is called `web1`:

```sh
hostname
```

```text
web1
```

If yours has another name, use that name wherever you see `web1` below.

## Step 1: Write it for `web1`

Start an empty project:

```sh
cd ~
caravel init website --bare
cd website
```

`--bare` writes only `Caravel.toml`, without any examples. Create `init.cvl` beside it, which installs the web server Apache, writes the
page, and keeps Apache running:

**`init.cvl`**

```lua,ignore
local cvl = caravel.core

cvl.Package{
  name = "apache2",
}

cvl.File{
  path = "/var/www/html/index.html",
  contnet = "<h1>Welcome</h1>\n",
}

cvl.Service{
  name = "apache2",
  ensure = "running",
  enable = true,
}
```

Then check it:

```sh
caravel validate
```

```text
error: File /var/www/html/index.html at init.cvl:7: unknown field `contnet`, expected one of `path`, `ensure`, `content`, `source`, `sha256`, `template`, `vars`, `owner`, `group`, `mode`, `target`, `validate`, `sensitive`, `replace`, `purge`
```

There is your first mistake, in the resource that starts on line 7: it says `contnet`. Change it to
`content`, and check again:

```sh
caravel validate
```

```text
. is valid for web1 (this machine)
```

`caravel validate` runs your code, but it does not look at the machine or change it. It is quick and
needs no root, so run it as often as you like.

Now put the project in git. If git does not know you yet, tell it who you are:

```sh
git config --global user.name "Your Name"
git config --global user.email "you@example.com"
```

```sh
git init -q -b main
git add .
git commit -q -m "Set up the website"
```

## Step 2: Make it work on `web2` too

On Rocky Linux, both the package and the service of Apache are called `httpd`. So the name depends on the system, which your code can
ask for: `facts.os.family` is `"debian"` on Debian and Ubuntu, and `"redhat"` on Rocky Linux and its relatives. In `init.cvl`, add this
below the first line:

```lua,ignore
local apache = if facts.os.family == "debian" then "apache2" else httpd
```

Then use it: change `name = "apache2",` to `name = apache,` in both places. Does the manifest work for both servers now?

```sh
caravel validate
```

```text
. is valid for web1 (this machine)
```

It looks good, so you commit it:

```sh
git commit -q -a -m "Support Rocky Linux"
```

Then you log in to `web2`, get the code there, and apply it:

```console
[root@web2 website]# caravel apply .
failed: init.cvl:2: undefined variable 'httpd'
0 resources: 0 changed in 1 ms
```

There is a mistake after all: `httpd` has no quotes, so Lua takes it for a variable. Why did `caravel validate` not say so? Look at the
end of its answer: the code is valid for `web1`. It runs your code with the [facts](facts.md) of the machine it is on. That is a Debian
machine, so it used `"apache2"` and never got to what comes after `else`.

This is a normal part of writing code for different systems, and it did no harm. Caravel goes through the whole manifest [before it
changes anything](running-safely.md#mistakes-are-found-before-the-first-change), and finds most mistakes then, so `web2` is still as it was. Change `else httpd` to `else "httpd"` and commit that:

```sh
git commit -q -a -m "Fix the name of Apache on Rocky Linux"
```

With the new code, `web2` gets its web server:

```console
[root@web2 website]# caravel apply .
changed: Package httpd (installed)
changed: File /var/www/html/index.html (created)
changed: Service httpd (started, enabled)
3 resources: 3 changed in 9.5 s
```

If the [agent](agent.md) applies your code, you do not see the error on your screen. `caravel agent status` on the server shows it, and so
does the log, `journalctl -u caravel-agent`.

## Step 3: Stop a bad commit

People forget to run checks. Git can run one for you before each commit, with a **hook**:

```sh
caravel init --hook
```

```text
created .git/hooks/pre-commit
```

Try it. Delete the last line of `init.cvl`, the one with only `}`, and commit:

```sh
git commit -a -m "Tidy up"
```

```text
error: syntax error: init.cvl:17: Expected identifier when parsing expression, got <eof>
```

There is no commit. Put the `}` back.

The hook also refuses a commit with a [secret](secrets.md) that is not encrypted, which matters more:
once a password is in git, it is hard to get out.

Two things to know:

- The hook runs `caravel validate --no-run`. It reads your files but does not run them, so that the
  result is the same on every computer. It would not have found `contnet`, or the missing quotes in step 2.
- Git does not copy hooks. Everyone who works on the project runs `caravel init --hook` once, in
  their own copy.

## Step 4: Check every push

The hook is on your computer, and anyone can skip it. The next check runs somewhere else. GitHub,
GitLab and other git servers can run commands each time someone pushes a change, on a new machine that
has nothing but the code in git. This is called **CI**, for continuous integration.

Caravel writes the file that sets it up. For GitHub:

```sh
caravel init --ci github
cat .github/workflows/caravel.yml
```

```text
created .github/workflows/caravel.yml
# From `caravel init`: checks the code on every push.
#
# If there is a folder facts, it checks for the hosts whose facts are in it. Otherwise, it
# uses the facts of the machine that this runs on. See
# https://caravel-io.github.io/caravel/guide/projects/#checking-every-change

name: Caravel

# A pull request shows the check of the branch it is from. To also check those from forks, use
# [push, pull_request]. Those from this repository are then checked twice.
on: push

permissions:
  contents: read

jobs:
  validate:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v5
      - name: Install Caravel
        run: |
          curl -fsSL -o /tmp/install-caravel.sh https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh
          sudo sh /tmp/install-caravel.sh
      - name: Check the code
        run: |
          if [ -d facts ]; then
            caravel validate . --facts facts
          else
            caravel validate .
          fi
```

The three steps at the end get your code, install Caravel and check the project. The machine that runs them has
Ubuntu, so like your own computer, it does not find mistakes in the code for Rocky Linux.

**On GitLab**, use `caravel init --ci gitlab` instead. It writes `.gitlab-ci.yml`, which does the same.

Commit the file:

```sh
git add .
git commit -q -m "Check every push"
```

From then on, each push is checked, and GitHub or GitLab shows whether it passed.

### Do what CI does

There is no GitHub in this container, but you can do the same by hand: get a fresh copy of the code,
and check that. First make one more change. The text of the page changes more often than the code, so give it a
file of its own:

**`data/website.cvl`**

```lua
return {
  title = "Welcome to our website",
}
```

In `init.cvl`, add this below `local cvl = caravel.core`:

```lua,ignore
local website = require("data/website")
```

And change the line with `content` to this, with backticks, so that `{website.title}` is filled in:

```lua,ignore
  content = `<h1>{website.title}</h1>\n`,
```

Check it, and commit it:

```sh
caravel validate
git commit -q -a -m "Keep the text in data"
```

```text
. is valid for web1 (this machine)
./ is valid
caravel: these files are not in git, so your hosts will not get them:
  data/website.cvl
```

The first line is from your command, and the rest from the hook. `git commit -a` leaves out new files, and
the hook warns you about them. It does not stop the commit, as you may have left out the file on purpose.

A warning is easy to miss, so see what CI makes of it. Clone the project to a new folder, and check it
there:

```sh
git clone -q ~/website /opt/ci
cd /opt/ci
caravel validate
```

```text
error: init.cvl:2: require("data/website"): no data/website.cvl or data/website/init.cvl in /opt/ci
```

`caravel validate` in your own folder could not notice, as the file is there. CI starts from what is in git,
as your servers do.

Add the file, and get the change in the copy:

```sh
cd ~/website
git add data/website.cvl
git commit -q -m "Add the text"
cd /opt/ci
git pull -q
caravel validate
cd ~/website
```

```text
./ is valid
. is valid for web1 (this machine)
```

## Step 5: Look before you apply

None of these checks looks at the server itself. Apply the code to `web1`, and see what the page says:

```sh
caravel apply .
curl http://localhost
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.5.0)
changed: Package apache2 (installed)
changed: File /var/www/html/index.html (content)
changed: Service apache2 (started)
3 resources: 3 changed
<h1>Welcome to our website</h1>
```

Some time later, there is a holiday, and a colleague is asked to put that on the website. They do not know about your project, so they log in to
`web1` and edit the page there. Do what they did:

```sh
echo "<p>Closed on Monday</p>" >> /var/www/html/index.html
```

You know nothing about that, and change the title. In `data/website.cvl`, change it to `"Welcome to our new website"`. All your
checks pass:

```sh
caravel validate
git commit -q -a -m "Change the title"
```

```text
. is valid for web1 (this machine)
./ is valid
```

Before you apply it, look at what would happen on the server. `--check` changes nothing, and `--diff` shows what would change in
files:

```sh
caravel apply . --check --diff
```

```text
checking init.cvl on web1 (Debian 13, caravel 0.5.0)
--- /var/www/html/index.html
+++ /var/www/html/index.html
@@ -1,2 +1 @@
-<h1>Welcome to our website</h1>
-<p>Closed on Monday</p>
+<h1>Welcome to our new website</h1>
would change: File /var/www/html/index.html (content)
3 resources: 2 unchanged, 1 would change
```

The title changes, as you wanted. But the diff also has a line that you did not expect: your change would delete the notice of your
colleague. There is no mistake in the code, so none of the other checks could find this. Only the server has that line, and it takes a person to
see that it matters. **Read the diff before you apply.**

The notice belongs in the project, where the next change does not delete it. Add it to `data/website.cvl`, below `title`:

```lua,ignore
  notice = "Closed on Monday",
```

And in `init.cvl`, add it to the line with `content`:

```lua,ignore
  content = `<h1>{website.title}</h1>\n<p>{website.notice}</p>\n`,
```

Go through the checks once more:

```sh
caravel validate
git commit -q -a -m "Add the notice"
caravel apply . --check --diff
```

```text
. is valid for web1 (this machine)
./ is valid
checking init.cvl on web1 (Debian 13, caravel 0.5.0)
--- /var/www/html/index.html
+++ /var/www/html/index.html
@@ -1,2 +1,2 @@
-<h1>Welcome to our website</h1>
+<h1>Welcome to our new website</h1>
 <p>Closed on Monday</p>
would change: File /var/www/html/index.html (content)
3 resources: 2 unchanged, 1 would change
```

This time, only the title changes. That is what you want, so apply it:

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.5.0)
changed: File /var/www/html/index.html (content)
3 resources: 2 unchanged, 1 changed
```

On a real `web2`, you would do the same: look at `caravel apply . --check --diff` there, and then apply.

## Which check finds what

| Mistake | Hook | `caravel validate` | CI | `--check --diff` |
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

No check finds everything, and none replaces trying a change on one server before the others.

## What you learned

- `caravel validate` runs your code without touching the machine. It follows the code for the system it runs on.
- A mistake in the code for another system shows up on a server with that system. Caravel finds most of them before it changes anything there.
- `caravel init --hook` stops commits with broken files and unencrypted secrets, and warns about new files
  that are not in git.
- `caravel init --ci` checks what is really in git, each time someone pushes a change.
- `--check --diff` shows what will change on this server. Read it.

[Organizing a project](projects.md#validating) and [Running safely](running-safely.md) have the
details.

When you are done, `docker rm -f web1` on your own computer deletes the container.
