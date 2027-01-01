#!/usr/bin/env bash
# Runs as root inside a systemd test container: GitRepo.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
G=caravel.core.GitRepo
rm -rf /srv/git /srv/app /srv/own /srv/work && mkdir -p /srv/git
if [ ! -e /usr/bin/git ]; then
  run "declare the package \"git\"" "$G{path='/srv/app', source='/srv/git/app.git'}"
  run "GitRepo /srv/app (created)" "caravel.core.Package{name='git'} $G{path='/srv/app', source='/srv/git/app.git'}" --check
  run "changed" "caravel.core.Package{name='git'}"
fi
id deployer >/dev/null 2>&1 || useradd --create-home deployer
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t

# A server with a branch, a tag, and someone who pushes to it.
git init -q --bare /srv/git/app.git
git -C /srv/git/app.git symbolic-ref HEAD refs/heads/trunk
git init -q /srv/work
work() { git -C /srv/work "$@"; }
push() { # TEXT
  echo "$1" >/srv/work/file
  work add file && work commit -q -m "$1" && work push -q /srv/git/app.git HEAD:refs/heads/trunk
}
push one
work tag -a -m v1 v1 && work push -q /srv/git/app.git v1
first=$(work rev-parse HEAD)
T="$G{path='/srv/app', source='/srv/git/app.git'"
holds() { [ "$(cat /srv/app/file)" = "$1" ] || fail "expected $1, found $(cat /srv/app/file)"; }

run "1 would change" "$T}" --check
[ ! -e /srv/app ] || fail "check mode made a checkout"
run "no branch or tag" "$T, ref='none'}"
[ ! -e /srv/app ] || fail "left half a checkout"
run "1 changed" "$T}"
run "1 unchanged, 0 changed" "$T}"
[ "$(git -C /srv/app branch --show-current 2>/dev/null || git -C /srv/app rev-parse --abbrev-ref HEAD)" = trunk ] ||
  fail "not on the branch"
push two
before=$(find /srv/app -printf '%p %T@\n' | sort)
run "(commit" "$T}" --check
[ "$(find /srv/app -printf '%p %T@\n' | sort)" = "$before" ] || fail "check mode changed the checkout"
run "(commit" "$T}"
holds two
run "(commit" "$T, ref='v1'}"
holds one
push three
# A tag does not move, and does not need the server.
mv /srv/git /srv/git.away
run "0 changed" "$T, ref='v1'}"
run "0 changed" "$T, ref='$first'}"
run "ls-remote failed" "$T}"
mv /srv/git.away /srv/git
run "0 changed" "$T, ref='$first'}"
run "(commit" "$T, ref='trunk'}"
holds three
echo "  branches, tags and commits ok"

# Someone's own work.
echo mine >/srv/app/untracked
echo edit >>/srv/app/file
run "someone changed files in /srv/app: file" "$T}"
run "someone changed files" "$G{path='/srv/app', ensure='absent'}"
run "(edits)" "$T, force=true}"
holds three
run "0 changed" "$T, force=true}"
[ "$(cat /srv/app/untracked)" = mine ] || fail "touched a file that git does not know"
echo local >/srv/app/file
git -C /srv/app commit -q -a -m local
run "commits that are not on the server" "$T}"
run "commits that are not on the server" "$G{path='/srv/app', ensure='absent'}"
[ -e /srv/app/file ] || fail "deleted someone's commits"
run "(commit" "$T, force=true}"
holds three
# The server's history was rewritten: that is nobody's work here.
work commit -q --amend -m rewritten
work push -q --force /srv/git/app.git HEAD:refs/heads/trunk
run "(commit" "$T}"
[ "$(git -C /srv/app log -1 --format=%s)" = rewritten ] || fail "not at the new history"
git clone -q --bare /srv/git/app.git /srv/git/moved.git
run "(source)" "$G{path='/srv/app', source='/srv/git/moved.git'}"
[ "$(git -C /srv/app config remote.origin.url)" = /srv/git/moved.git ] || fail "source not changed"
echo "  local changes ok"

# As another user, in a folder that only root can write to.
cp -r /srv/git/app.git /srv/git/own.git && chown -R deployer: /srv/git/own.git
O="$G{path='/srv/own', source='/srv/git/own.git', owner='deployer'"
run "1 changed" "$O}"
run "0 changed" "$O}"
[ -z "$(find /srv/own ! -user deployer)" ] || fail "some files belong to another user"
run "belongs to deployer" "$G{path='/srv/own', source='/srv/git/own.git'}"
run "does not exist" "$G{path='/srv/x', source='/srv/git/own.git', owner='nobody-here'}"
mkdir -p /srv/files && touch /srv/files/x
run "is not a git checkout" "$G{path='/srv/files', source='/srv/git/app.git'}"
run "is not a git checkout" "$G{path='/srv/files', ensure='absent'}"
run "parent directory" "$G{path='/srv/none/app', source='/srv/git/app.git'}"
# Without history, and with it again.
H="$G{path='/srv/shallow', source='file:///srv/git/app.git'"
count() { git -C /srv/shallow rev-list --count HEAD; }
run "1 changed" "$H, shallow=true}"
run "0 changed" "$H, shallow=true}"
[ "$(count)" = 1 ] || fail "not shallow"
push four
run "(commit" "$H, shallow=true}"
[ "$(count)" = 1 ] && [ "$(cat /srv/shallow/file)" = four ] || fail "a shallow update went wrong"
run "(commit" "$H, shallow=true, ref='v1'}"
run "(commit" "$H, shallow=true, ref='$(work rev-parse HEAD)'}"
echo x >/srv/shallow/file && git -C /srv/shallow commit -q -a -m mine
run "commits that are not on the server" "$H, shallow=true}"
run "(commit" "$H, shallow=true, force=true}"
run "(shallow)" "$H}"
run "0 changed" "$H}"
[ "$(count)" = "$(work rev-list --count HEAD)" ] || fail "the history is not complete"
run "0 changed" "$H, shallow=true}"
push five
run "(commit" "$H, shallow=true}"
[ "$(count)" -gt 1 ] || fail "shortened the history"
echo "  shallow ok"

# A submodule with one of its own.
git config --global protocol.file.allow always # git trusts no local submodules by default
for name in inner outer; do
  git init -q --bare /srv/git/$name.git
  git -C /srv/git/$name.git symbolic-ref HEAD refs/heads/trunk
  git init -q "/srv/work-$name"
done
cd /srv/work-inner && echo inner >i && git add i && git commit -q -m i && git push -q /srv/git/inner.git HEAD:refs/heads/trunk
cd /srv/work-outer && git submodule --quiet add /srv/git/inner.git 'in ner' && git commit -q -m o &&
  git push -q /srv/git/outer.git HEAD:refs/heads/trunk
cd /srv/work && git submodule --quiet add /srv/git/outer.git sub && cd /
push six
M="$G{path='/srv/subs', source='/srv/git/app.git'"
deep="/srv/subs/sub/in ner/i"
run "1 changed" "$M}"
[ ! -e "$deep" ] || fail "checked out submodules without being asked"
run "(submodules)" "$M, submodules=true}" --check
run "(submodules)" "$M, submodules=true}"
[ "$(cat "$deep")" = inner ] || fail "no submodule in the submodule"
run "0 changed" "$M, submodules=true}"
echo edit >"$deep"
run "someone changed files in /srv/subs: sub/in ner/i" "$M, submodules=true}"
run "someone changed files in /srv/subs: sub/in ner/i" "$G{path='/srv/subs', ensure='absent'}"
run "(edits)" "$M, submodules=true, force=true}"
[ "$(cat "$deep")" = inner ] || fail "an edit in a submodule was kept"
echo mine >"$deep" && git -C "$(dirname "$deep")" commit -q -a -m mine
run "commits that are not on the server" "$M, submodules=true}"
run "commits that are not on the server" "$G{path='/srv/subs', ensure='absent'}"
run "(submodules)" "$M, submodules=true, force=true}"
[ "$(cat "$deep")" = inner ] || fail "a commit in a submodule was kept"
# A new version of the innermost one arrives through both.
cd /srv/work-inner && echo newer >i && git commit -q -a -m i2 && git push -q /srv/git/inner.git HEAD:refs/heads/trunk
cd '/srv/work-outer/in ner' && git pull -q origin trunk && cd .. && git commit -q -a -m o2 &&
  git push -q /srv/git/outer.git HEAD:refs/heads/trunk
cd /srv/work/sub && git pull -q origin trunk && cd / && work add sub
push seven
run "(commit" "$M, submodules=true}"
[ "$(cat "$deep")" = newer ] || fail "the submodules were not updated"
run "0 changed" "$M, submodules=true}"
run "1 changed" "$G{path='/srv/subs-shallow', source='file:///srv/git/app.git', shallow=true, submodules=true}"
run "0 changed" "$G{path='/srv/subs-shallow', source='file:///srv/git/app.git', shallow=true, submodules=true}"
[ "$(cat "/srv/subs-shallow/sub/in ner/i")" = newer ] || fail "no shallow submodules"
echo "  submodules ok"

# A private repository, which only its deploy key can read.
if command -v apt-get >/dev/null; then
  apt-get install -y -q openssh-server >/dev/null 2>&1
else
  dnf install -y -q openssh-server openssh-clients >/dev/null 2>&1
fi
ssh-keygen -A >/dev/null
mkdir -p /run/sshd
id githost >/dev/null 2>&1 || useradd --create-home --shell /bin/sh githost
usermod -p '*' githost
cp -r /srv/git/own.git /home/githost/private.git
install -d -m 700 -o githost /home/githost/.ssh /home/deployer/.ssh
ssh-keygen -q -t ed25519 -N '' -f "/srv/deploy key"
ssh-keygen -q -t ed25519 -N '' -f /home/deployer/.ssh/id_ed25519
cp "/srv/deploy key.pub" /home/githost/.ssh/authorized_keys
chown -R githost: /home/githost && chown deployer "/srv/deploy key" && chown -R deployer: /home/deployer/.ssh
# keys.sh, which runs earlier, makes the system's sshd look for keys elsewhere.
/usr/sbin/sshd -p 2223 -o PidFile=/run/test-sshd-git.pid -o AuthorizedKeysFile=.ssh/authorized_keys
P="$G{path='/srv/private', source='ssh://githost@localhost:2223/home/githost/private.git', owner='deployer'"
K="ssh_key='/srv/deploy key'"
run "Host key verification failed" "$P, $K}"
ssh-keyscan -p 2223 localhost >/etc/ssh/ssh_known_hosts 2>/dev/null
run "Permission denied" "$P}" # with the user's own key
run "declare a File first" "$P, ssh_key='/srv/none'}"
run "1 changed" "$P, $K}"
run "0 changed" "$P, $K}"
[ "$(stat -c %U /srv/private/file)" = deployer ] || fail "wrong owner"
kill "$(cat /run/test-sshd-git.pid)"
rm -f /etc/ssh/ssh_known_hosts "/srv/deploy key" "/srv/deploy key.pub"
echo "  a deploy key ok"

run "1 changed" "$G{path='/srv/subs', ensure='absent'}"
run "has files that are not in git: untracked;" "$G{path='/srv/app', ensure='absent'}"
rm /srv/app/untracked
for name in app own shallow subs-shallow private; do
  run "1 changed" "$G{path='/srv/$name', ensure='absent'}"
  run "0 changed" "$G{path='/srv/$name', ensure='absent'}"
  [ ! -e /srv/$name ] || fail "left /srv/$name behind"
done
userdel -r deployer 2>/dev/null || true
userdel -r githost 2>/dev/null || true
rm -rf /srv/work-inner /srv/work-outer /root/.gitconfig

# A module from git.
mkdir -p /srv/work/more /srv/project && cd /srv/project
cat >/srv/work/more/Note.cvl <<'END'
export type Params = { text: string }
return function(p: Params) caravel.core.File{ path = "/srv/note", content = p.text } end
END
work add more && work commit -q -m module && work tag m1
echo 'manifest = "init.cvl"' >Caravel.toml
echo 'caravel.notes.Note{ text = "hello" }' >init.cvl
caravel module add /srv/work --tag m1 --dir more --name notes || fail "module add"
caravel apply . | grep -F "changed: File /srv/note (created) in notes.Note" || fail "a module from git"
[ "$(stat -c %a /var/cache/caravel/modules)" = 700 ] || fail "others can read the modules"
mv /srv/work /srv/away
caravel apply . | grep -F "1 unchanged, 0 changed" || fail "a module that is there already"
rm -rf /var/cache/caravel
out=$(caravel apply . 2>&1) && fail "ran without a module"
grep -F "git fetch failed" <<<"$out" || { echo "$out"; fail "a repository that is gone"; }
cd / && rm -rf /srv/project /srv/away /srv/note /var/cache/caravel
echo "  a module from git ok"
rm -rf /srv/git /srv/work /srv/files
echo "  owners and removing ok"
