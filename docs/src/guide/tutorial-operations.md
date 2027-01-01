# Tutorial 8: Operating your servers

Your servers follow your code. In this last tutorial you do what comes up every week: see how they are, add
one, work on one by hand, try a change on one before the others get it, and take back a mistake.

It takes about 30 minutes, and carries on from [Tutorial 7](tutorial-shared-secrets.md). Do everything
on `desk`, in `~/tortuga`, unless it says otherwise.

## Step 1: See how they are

```sh
tools/all.sh caravel agent status
```

```text
== web1
running since 09:12 UTC, version 0.9.0
manifest: manifests/role/web.cvl
source: git@desk:tortuga.git, main (3f1c2ab)
last run: 11:42 UTC, 1 changed, 19 unchanged
next run: 12:12 UTC, then 30 min after each run
...
```

Look at two things: that the last run did not fail, and that the commit after `source` is the newest one,
which `git log -1 --oneline` shows. A server can be a commit or two behind, as it looks for new ones every
30 minutes. For just those lines:

```sh
tools/all.sh caravel agent status | grep -e == -e source -e last
```

## Step 2: Add a server

It is getting busy, so you need a third web server. The steps are those of Tutorials 6 and 7. On your
computer:

```sh
docker run -d --name web3 --hostname web3 --network fleet --cap-add SYS_ADMIN \
  --security-opt writable-cgroups=true --security-opt apparmor=unconfined \
  --tmpfs /run --tmpfs /run/lock caravel-try
docker cp desk:/root/tortuga/tools/join.sh - | docker cp - web3:/root/
docker exec -it web3 bash /root/join.sh web
```

On `desk`, add the line that it shows to `data/servers.cvl`, and run the command that it shows:

```sh
caravel secrets host add web3 <public key>
```

Then:

```sh
git commit -a -m "Add web3"
git push
caravel apply manifests/role/git.cvl
```

In your other window, press Enter, and answer `yes` when SSH asks about `desk`. When `web3` is ready, tell the load balancer:

```sh
ssh lb1 caravel agent once
curl http://lb1:8080/ http://lb1:8080/ http://lb1:8080/
```

The answers now come from three servers.

## Step 3: Pause one

Something is odd on `web1`, and you want to try things there by hand. Tell the agent to keep its hands off,
and tell your colleagues why:

```sh
ssh web1 caravel agent pause --for 2h "'Blackbeard is looking into slow pages'"
```

(The text has two pairs of quotes because SSH takes one away.) Now change something by hand, and have all
servers do a run:

```sh
ssh web1 'echo "X marks the spot" > /var/www/blog/index.html'
tools/all.sh caravel agent once
```

```text
== web1
paused until 14:05 UTC: Blackbeard is looking into slow pages
checking manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
would change: File /var/www/blog/index.html (content)
...
```

`web1` says what it would do, and does not do it. Your test stays. When you know what was wrong, put the
solution in the code, not on the server, and let the agent go on:

```sh
ssh web1 caravel agent resume
ssh web1 caravel agent once
```

```text
resumed; the next run makes changes again
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /var/www/blog/index.html (content)
...
```

To also keep visitors away from it meanwhile, use `maintenance = true`, as in
[Tutorial 6](tutorial-roles.md#step-5-a-change-for-one-role).

## Step 4: Try a change on one server first

A mistake that you push to `main` reaches every server. For a change that you are not sure of, use a
branch, and have a single server follow it.

Make the branch:

```sh
git checkout -b new-page
```

In `manifests/profile/web.cvl`, change the line with `content` to:

```lua,ignore
    content = `<h1>{site.title}</h1>\n<p>Fresh from {facts.network.hostname}</p>\n`,
```

```sh
git commit -a -m "Another text below the title"
git push -u origin new-page
```

No server does anything, as all of them follow `main`. Pick `web3`, and look at what the branch would change
there:

```sh
ssh web3 caravel agent once --check --diff --branch new-page
```

```text
using branch new-page (a90d4e7) for this run only; the settings stay on main
checking manifests/role/web.cvl on web3 (Debian 13, caravel 0.9.0)
--- /var/www/blog/index.html
+++ /var/www/blog/index.html
@@ -1,2 +1,2 @@
 <h1>The ship's log</h1>
-<p>Served by web3</p>
+<p>Fresh from web3</p>
would change: File /var/www/blog/index.html (content)
...
```

`--check` changes nothing, and `--diff` shows the lines of each file that would change. It looks right, so
let it happen, by leaving both out:

```sh
ssh web3 caravel agent once --branch new-page
curl http://lb1:8080/ http://lb1:8080/ http://lb1:8080/
```

```text
using branch new-page (a90d4e7) for this run only; the settings stay on main
applying manifests/role/web.cvl on web3 (Debian 13, caravel 0.9.0)
changed: File /var/www/blog/index.html (content)
...
<h1>The ship's log</h1>
<p>Served by web1</p>
<h1>The ship's log</h1>
<p>Served by web2</p>
<h1>The ship's log</h1>
<p>Fresh from web3</p>
```

One in three visitors now gets the new page. This lasts until the next run of the agent on `web3`, at most 30
minutes, which puts back what is in `main`. Nothing has to be set back, so you cannot forget it. The
status says which branch the last run used:

```sh
ssh web3 caravel agent status
```

```text
...
source: git@desk:tortuga.git, main
last run: 12:20 UTC, branch new-page (a90d4e7), 5 changed, 15 unchanged
...
```

Is half an hour not enough to be sure? Then run `caravel config set source.branch new-page` on `web3`. It
follows the branch from its next run on, and gets each commit that you push to it. Set it back to `main` when you
are done, or `web3` misses every later change.

The new page is good, so give it to everyone:

```sh
git checkout main
git merge new-page
git push
tools/all.sh caravel agent once
tools/all.sh caravel agent status | grep -e == -e source
```

```text
== web1
source: git@desk:tortuga.git, main (3f1c2ab)
== lb1
source: git@desk:tortuga.git, main (3f1c2ab)
== web2
source: git@desk:tortuga.git, main (3f1c2ab)
== web3
source: git@desk:tortuga.git, main (3f1c2ab)
```

All on the same branch, and the same commit.

## Step 5: Take back a mistake

This time you are in a hurry, and go straight to `main`. In `templates/sites.conf.tmpl`, delete the `;` at the
end of the line with `root`. Then:

```sh
caravel lint
git commit -a -m "Tidy up the settings of nginx"
git push
tools/all.sh caravel agent once
```

`lint` finds nothing wrong. It knows Caravel's language, but not that of nginx. The servers find
the mistake:

```text
== web1
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/conf.d/sites.conf (content)
failed: Service nginx at manifests/profile/web.cvl:34: systemctl reload -- nginx.service failed ...
...
... unexpected "}" in /etc/nginx/conf.d/sites.conf:5
...
```

The sites still work, as nginx goes on with its old settings if it cannot read the new ones. But it would not survive a restart, and what comes after the service in the code
did not run. Each run tries the reload again, and fails, until the mistake is gone. A `validate` on the file could not have found this, as nginx can only check its whole configuration, and this is one part of it. So it is best to go back to what worked first, and to look for the mistake later:

```sh
git revert --no-edit HEAD
git push
tools/all.sh caravel agent once
```

```text
== web1
applying manifests/role/web.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/conf.d/sites.conf (content)
changed: Service nginx (reloaded)
...
```

A revert is a new commit like any other, so it reaches the servers in the same way. Find the mistake
afterward, on a branch.

Going back has a limit. Caravel makes a server as the code says, and does not remember what older code
did. If a commit adds a file and you revert it, the file stays on the servers, because no code mentions it
any more. To remove it, declare it with `ensure = "absent"` for a while.

## Step 6: Say goodbye to a server

It is quiet again, and `web3` can go. Take it out of the code first, so that the load balancer stops using
it. Delete its entry from `data/servers.cvl`, and then:

```sh
caravel secrets host remove web3
git commit -a -m "Remove web3"
git push
caravel apply manifests/role/git.cvl
ssh lb1 caravel agent once
```

`caravel secrets host remove` asks before it changes anything, and lists the files that web3 could read, since it may still have a copy of them.

Then delete the machine, on your computer:

```sh
docker rm -f web3
```

A real server has a disk, with the password of the app on it. Erase it. If you cannot be sure of that, change
the password, as in [Tutorial 7](tutorial-shared-secrets.md#step-5-somebody-broke-into-web2).

## Clean up

You have come to the end. To delete everything that you made, on your computer:

```sh
docker rm -f desk web1 web2 lb1
docker network rm fleet
```

## What you learned

- `caravel agent status` shows if a server is up to date. Compare the commits.
- A new server is one script, one line and one command for its key.
- Pause a server to work on it by hand, and put the solution in the code.
- `caravel agent once --branch` tries a branch on one server, and `--check --diff` shows first what it would do.
- `git revert` takes back a change, but does not remove what the change created.

## Your own servers

You now have all the parts. To use them for real:

- Begin with one server that does not matter much, and one profile. Look at `caravel apply --check --diff`
  before you let the agent loose.
- Use the git server that you have. Give each server a key that may only read, and require a review
  for `main`.
- Have git or your CI [run `caravel lint`](projects.md#check-code-in-git-and-ci) on every change.
- Back up your secrets key, or have a second admin.
- Read [Running safely](running-safely.md).

That was the last part of [The Caravel guide](caravel-guide.md).
