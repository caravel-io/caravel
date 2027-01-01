# Tutorial: Checking every change with GitHub Actions

GitHub can check every change on a machine of its own, and refuse to merge one that does not pass. Your servers then only get code that was checked.

This goes on with the project from [Checking on your computer](tutorial-checking.md). Any other project in git works too. It takes about 15 minutes, and
you need an account on GitHub, with a computer that can push to it. GitLab is [at the end](#on-gitlab).

## Step 1: Add the workflow

```sh
caravel init --ci github
cat .github/workflows/caravel.yml
```

```text
created .github/workflows/caravel.yml
# From `caravel init`: checks the code on every push.
#
# This finds what is wrong on every host, and files that `caravel fmt` would change. If there is a
# folder facts, it also checks that the code works on the hosts whose facts are in it. See
# https://caravel-io.github.io/caravel/guide/projects/#check-code-in-git-and-ci

name: Caravel

# A pull request shows the check of the branch it is from. To also check those from forks, use
# [push, pull_request]. Those from this repository are then checked twice.
on: push

permissions:
  contents: read

jobs:
  check:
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
            caravel lint .
          fi
      - name: Check the format
        run: caravel fmt --check .
```

The steps at the end get your code from git, install Caravel, and run `caravel lint`. The last one checks that all code is in the usual style, in which `caravel fmt` writes it. You can change this file as you like.

The workflow installs the latest release of Caravel, which can be newer than the one on your servers. To check with the same version, name it in the line that runs the installer, such as
`sudo CARAVEL_VERSION=0.9.0 sh /tmp/install-caravel.sh`.

Create an empty repository on GitHub, without a README. A private one is best for the code of your servers. Then commit and push, with the address
that GitHub shows:

```sh
git add .
git commit -q -m "Check every push"
git remote add origin git@github.com:you/website.git
git push -u origin main
```

The result is on the page of the repository, under **Actions**.

## Step 2: Make a change that does not pass

The text of the page changes more often than the code, so give it a file of its own. Work on a branch:

```sh
git switch -c text
```

**`data/website.cvl`**

```lua
return {
  title = "Welcome aboard",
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

Check it, commit it and push the branch:

```sh
caravel lint
git commit -q -a -m "Keep the text in data"
git push -u origin text
```

```text
no mistakes found in .
no mistakes found in ./
caravel: these files are not in git, so your hosts will not get them:
  data/website.cvl
```

`git commit -a` leaves out new files, and the hook warns about that. It does not stop the commit, as you may have left out the file on purpose.
`caravel lint` could not notice, as the file is on your computer.

On GitHub, open a pull request from the branch `text`. The check fails, and its log has this line:

```text
error: init.cvl:2: require("data/website"): no data/website.cvl or data/website/init.cvl in /home/runner/work/website/website
```

GitHub starts from what is in git, as your servers do. Add the file:

```sh
git add data/website.cvl
git commit -q -m "Add the text"
git push
```

The pull request then shows that the check passed.

## Step 3: Refuse what does not pass

So far, GitHub shows the result, and lets you merge anyway. To change that, go to **Settings**, **Rules**, **Rulesets** of the repository, and make a new
branch ruleset:

1. Under **Target branches**, include the default branch.
2. Turn on **Require a pull request before merging**.
3. Turn on **Require status checks to pass**, and add the check `check`. That is the name of the job in the workflow.
4. Set **Enforcement status** to **Active**, and save it.

For a private repository, GitHub needs a paid plan for this. Without one, the result is still shown.

From now on, `main` only gets code that was checked.

## Step 4: Deploy what is merged

The [agent](agent.md#get-the-code-from-git) on each server can follow the branch `main`. In `/etc/caravel/config.toml` there:

```toml
manifest = "init.cvl"

[source]
git = "https://github.com/you/website.git"
branch = "main"
```

For a private repository, use the address that starts with `git@`, and give root on the server an SSH key that can only read this repository, which GitHub
calls a deploy key.

To merge a pull request is then to deploy it: each server gets it at its next run, within 30 minutes by default. If GitHub cannot be reached, a server goes on
with the code that it has. It also does that if GitHub does not accept its key any more, but the run then counts as failed.

Before you merge, look at what the branch would do on one server:

```sh
sudo caravel agent once --check --diff --branch text
```

GitHub needs no access to your servers for any of this, as they get the code themselves.

## A module

In the repository of a [module](modules.md), `caravel init --ci github` writes a workflow that also runs [`caravel module test`](modules.md#test-a-module-in-a-container): the tests in Rust, if there are any, and the examples in a container. For a module in
Rust, there is a second one that publishes the binaries. See [Deploying your modules](deploying-modules.md).

## On GitLab

`caravel init --ci gitlab` writes `.gitlab-ci.yml`, which does the same. To refuse what does not pass, turn on **Pipelines must succeed** in the settings
for merge requests of the project.
