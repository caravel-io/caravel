#!/usr/bin/env bash
# Runs as root inside a test container: GitRepo, for what gitrepos.sh does not cover. Needs no network once git is there.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
try() { echo "$1" >/tmp/t.cvl; shift; out=$(timeout 60 caravel apply /tmp/t.cvl "$@" 2>&1 </dev/null) || true; }
run() { # WANT MANIFEST [OPTIONS]
  local want=$1
  shift
  try "$@"
  found "$want" || { echo "$out"; fail "expected '$want' from: $(cat /tmp/t.cvl)"; }
}
G=caravel.core.GitRepo
command -v git >/dev/null || run "1 changed" "caravel.core.Package{name='git'}"
id worker >/dev/null 2>&1 || useradd -m worker
w=/srv/gitrepo-test
rm -rf $w && mkdir -p $w/git $w/work
export HOME=/root GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
git config --global protocol.file.allow always # git trusts no local submodules by default

# server NAME makes an empty repository; put NAME FILE TEXT [BRANCH] pushes a commit to it.
at() { local n=$1; shift; git -C $w/work/$n "$@"; }
server() {
  git init -q --bare $w/git/$1.git 2>/dev/null
  git -C $w/git/$1.git symbolic-ref HEAD refs/heads/trunk
  git init -q $w/work/$1 2>/dev/null
  at $1 symbolic-ref HEAD refs/heads/trunk
  at $1 remote add origin $w/git/$1.git
}
push() { at $1 add -A && at $1 commit -q -m "${2:-more}" && at $1 push -q origin HEAD:refs/heads/${3:-trunk}; }
put() { mkdir -p "$(dirname "$w/work/$1/$2")" && echo "$3" >"$w/work/$1/$2" && push $1 "$3" ${4:-trunk}; }

server a
put a file one
put a dir/f d
R="$G{path='$w/x', source='$w/git/a.git'"
fresh() { rm -rf $w/x; run "1 changed" "$R}"; }

# What a person can leave behind: refused without force, gone with it, and then nothing changes.
mend() { # WHAT WANT
  run "$2" "$R}"
  run "1 changed" "$R, force=true}"
  run "1 unchanged, 0 changed" "$R, force=true}"
  [ "$(git -C $w/x rev-parse HEAD)" = "$(at a rev-parse HEAD)" ] && [ -z "$(git -C $w/x status --porcelain -uno)" ] ||
    fail "force did not repair: $1"
}
edits="someone changed files in $w/x: "
fresh; chmod +x $w/x/file; mend mode "${edits}file"
fresh; rm $w/x/file; mend deleted "${edits}file"
fresh; echo x >$w/x/new; git -C $w/x add new; mend staged "${edits}new"
fresh; mkdir $w/out; echo keep >$w/out/f; rm -r $w/x/dir; ln -s $w/out $w/x/dir; mend "a link that leads outside" "${edits}dir/f"
[ "$(cat $w/out/f)" = keep ] || fail "wrote through a link in the tree"
fresh; git -C $w/x checkout -q --detach; echo d >$w/x/file; git -C $w/x commit -qam d; mend detached "commits that are not on the server"
echo "  what people leave behind ok"

# Not a checkout, or not one of ours to use.
run "is not a git checkout" "$G{path='$w/work', source='$w/git/a.git'}"
fresh; mv $w/x/.git $w/moved.git; echo "gitdir: $w/moved.git" >$w/x/.git; run "is not a git checkout" "$R, force=true}"
rm $w/x/.git; ln -s $w/moved.git $w/x/.git; run "is not a git checkout" "$R, force=true}"; rm -rf $w/moved.git
rm -rf $w/x; ln -s $w/work/a $w/x; run "is not a folder" "$R}"; rm $w/x
mkdir $w/x; run "1 changed" "$R}" # an empty folder
mkdir $w/x/sub; I="$G{path='$w/x/sub/in', source='$w/git/a.git'}"
run "1 changed" "$I"; run "1 unchanged" "$R}"
rm $w/x/sub/in/.git/HEAD; run "not a git repository" "$I" # and not the one around it
echo "  other folders ok"

# Repositories without a main branch, and one whose main branch changes.
server empty
run "has no main branch; set ref" "$G{path='$w/e', source='$w/git/empty.git'}"
[ ! -e $w/e ] || fail "left half a checkout"
fresh; put a file main main; git -C $w/git/a.git symbolic-ref HEAD refs/heads/main
run "(commit" "$R}"; [ "$(git -C $w/x rev-parse --abbrev-ref HEAD)" = main ] || fail "did not follow the main branch"
git -C $w/git/a.git symbolic-ref HEAD refs/heads/trunk; at a push -q origin HEAD:trunk

# Nothing is taken as an option, run, or fetched in an odd way.
for s in "ext::touch%20$w/ran" "-u:x" "ssh://-oProxyCommand=id/x" "$w/git/a.git;id" "$w/\$(id)" "foo::bar" "a.git" "" " "; do
  run "0 changed, 1 failed" "$G{path='$w/odd', source=[[$s]]}"
done
for r in -f HEAD refs/heads/trunk origin/trunk 'trunk;id' '$(id)' '@{u}' 'trunk~1' 'a b' '' 1234567; do
  run "0 changed, 1 failed" "$G{path='$w/odd', source='$w/git/a.git', ref=[[$r]]}"
done
[ ! -e $w/odd ] && [ ! -e $w/ran ] || fail "left something behind"
for p in "a b" "it's" "-x" '%d$x' "a:b" "é"; do
  run "1 changed" "$G{path=[[$w/$p]], source='$w/git/a.git'}"
  run "1 unchanged" "$G{path=[[$w/$p]], source='$w/git/a.git'}"
done
echo "  odd values ok"

# Root never runs git in what a user owns, and what the user set there runs as the user.
cp -r $w/git/a.git /home/worker/a.git && chown -R worker: /home/worker/a.git
O="$G{path='/home/worker/w', source='/home/worker/a.git'"
run "1 changed" "$O, owner='worker'}"
printf '#!/bin/sh\nid -un >>/home/worker/ran\nexit 1\n' >/home/worker/mon && chmod 755 /home/worker/mon
git config -f /home/worker/w/.git/config core.fsmonitor /home/worker/mon && chown worker: /home/worker/w/.git/config
run "belongs to worker" "$O}"
run "1 unchanged" "$O, owner='worker'}"
run "1 would change" "$G{path='/home/worker/w', ensure='absent'}" --check
chown root /home/worker/w
run "0 changed, 1 failed" "$O}"
[ ! -e /home/worker/ran ] || ! grep -qv worker /home/worker/ran || fail "ran a program of a user as root"
ln -s /srv /home/worker/l && chown -h worker /home/worker/l
run "another user could have made" "$G{path='/home/worker/l/z', source='/home/worker/a.git', owner='worker'}"
rm -rf /home/worker/{w,l,ran,mon,a.git}
echo "  users ok"

# Each of these was a bug.
bugs=0
bug() { echo "FAIL: $*" >&2; bugs=$((bugs + 1)); }

# Was a bug: the path of a submodule becomes a part of a sed script, which can run commands. Even with --check.
server lib
put lib f x
printf 'a\r\n' >$w/work/lib/crlf
at lib -c core.autocrlf=false add crlf && at lib commit -q -m crlf
echo '* text' >$w/work/lib/.gitattributes
at lib update-index --assume-unchanged crlf && push lib
server evil
put evil f 1
at evil submodule --quiet add --name one $w/git/lib.git "touch $w/pwned #|e;#" && push evil
E="$G{path='$w/evil', source='$w/git/evil.git', submodules=true}"
run "1 changed" "$E"
try "$E" --check
[ ! -e $w/pwned ] || bug "a repository ran a command as root"

# Was a bug: deleting asks nothing about commits on other branches, or a stash.
fresh
git -C $w/x checkout -q -b mine && echo w >$w/x/w && git -C $w/x add w && git -C $w/x commit -q -m w && git -C $w/x checkout -q trunk
try "$G{path='$w/x', ensure='absent'}"
[ -e $w/x ] || bug "deleted commits that exist nowhere else"
fresh
echo stash >$w/x/file && git -C $w/x stash -q
try "$G{path='$w/x', ensure='absent'}"
[ -e $w/x ] || bug "deleted a stash"

# Was a bug: a file that git ignores is overwritten when a new commit brings one of that name.
fresh
echo '*.ini' >$w/x/.git/info/exclude && echo mine >$w/x/db.ini
put a db.ini theirs
try "$R}"
[ "$(cat $w/x/db.ini)" = mine ] || bug "overwrote a file that git ignores"
# Nor in later runs, which must not take the refusal for a checkout that was stopped.
try "$R}"
[ "$(cat $w/x/db.ini)" = mine ] || bug "overwrote it in the second run"
grep -q "would be overwritten" <<<"$out" || bug "does not say why: $out"
rm $w/x/db.ini
try "$R}"
[ "$(cat $w/x/db.ini)" = theirs ] || bug "does not go on without the file"

# Was a bug: after a run that was stopped during the checkout, Caravel takes its own half for someone's work.
server big
mkdir $w/work/big/d
for i in $(seq 60); do echo $i >$w/work/big/d/$i; done
echo '* filter=slow' >$w/work/big/.gitattributes
push big one
for i in $(seq 60); do echo x$i >$w/work/big/d/$i; done
push big two
B="$G{path='$w/big', source='$w/git/big.git'"
run "1 changed" "$B, ref='$(at big rev-parse HEAD~1)'}"
git -C $w/big config filter.slow.smudge 'sleep 0.05; cat'
echo "$B}" >/tmp/t.cvl
timeout -s TERM 1 caravel apply /tmp/t.cvl >/dev/null 2>&1 </dev/null || true
git -C $w/big config --unset filter.slow.smudge
try "$B}"
grep -q "1 changed" <<<"$out" || bug "cannot go on after a run that was stopped"

# Was a bug: the address is changed before the download. If that fails, the next run takes the old tag for the new one.
server other
put other file other
at a tag v1 && at a push -q origin v1 && at other tag v1 && at other push -q origin v1
rm -rf $w/x
run "1 changed" "$R, ref='v1'}"
blob=$(at other rev-parse HEAD:file)
object=$w/git/other.git/objects/${blob:0:2}/${blob:2}
mv $object $w/away
M="$G{path='$w/x', source='$w/git/other.git', ref='v1'}"
run "0 changed, 1 failed" "$M"
mv $w/away $object
try "$M"
[ "$(cat $w/x/file)" = other ] || bug "keeps the tag of the old address, and says all is well"

# Was a bug: the reload is lost if the run ends between the checkout and the end of the resource.
C="$R, on_change=function() print('RELOADED') end}"
rm -rf $w/x
run RELOADED "$C"
printf '#!/bin/sh\nexit 1\n' >$w/x/.git/hooks/post-checkout && chmod +x $w/x/.git/hooks/post-checkout
put a file five
try "$C"
rm $w/x/.git/hooks/post-checkout
first=$out
try "$C"
grep -q RELOADED <<<"$first$out" || bug "on_change never ran for a new commit"

# Was a bug: repositories whose line endings do not fit their .gitattributes always look edited.
L="$G{path='$w/lib', source='$w/git/lib.git'"
try "$L}"
try "$L}"
! grep -q "someone changed" <<<"$out" || bug "takes a fresh checkout for someone's edits"
# An update that changes such a file, or removes it, and one that does not.
put lib f y
try "$L}"
[ "$(cat $w/lib/f)" = y ] && [ "$(od -An -c $w/lib/crlf | tr -d ' ')" = 'a\r\n' ] || bug "an update next to such a file: $out"
blob=$(printf 'b\r\n' | at lib hash-object -w --no-filters --stdin)
at lib update-index --no-assume-unchanged crlf
at lib update-index --cacheinfo 100644,$blob,crlf && at lib commit -q -m b && at lib push -q origin HEAD:trunk
try "$L}"
[ "$(od -An -c $w/lib/crlf | tr -d ' ')" = 'b\r\n' ] || bug "an update of such a file: $out"
echo edit >>$w/lib/crlf
try "$L}"
grep -q "someone changed files.*crlf" <<<"$out" || bug "does not see an edit of such a file: $out"
rm -rf $w/lib
try "$L, force=true}"
try "$L, force=true}"
grep -q "1 unchanged" <<<"$out" || bug "changes on every run with force"

# Was a bug: the object of an annotated tag as `ref` is checked out again on every run.
at a tag -a -m t annotated && at a push -q origin annotated
rm -rf $w/x
try "$R, ref='$(at a rev-parse annotated)'}"
try "$R, ref='$(at a rev-parse annotated)'}"
grep -q "1 unchanged" <<<"$out" || bug "the hash of an annotated tag changes on every run"

# Was a bug: a submodule with `update = none` changes on every run.
server sub
put sub s s1
server none
put none f 1
at none submodule --quiet add $w/git/sub.git m && git config -f $w/work/none/.gitmodules submodule.m.update none && push none
N="$G{path='$w/none', source='$w/git/none.git', submodules=true}"
try "$N"
try "$N"
grep -q "1 unchanged" <<<"$out" || bug "a submodule with update = none changes on every run"

# Was a bug: a branch rel/1 cannot be fetched where a branch rel is known that is gone.
put a file rel rel
rm -rf $w/x
run "1 changed" "$R, ref='rel'}"
at a push -q origin :rel && put a file rel1 rel/1
try "$R, ref='rel/1'}"
grep -q "1 changed" <<<"$out" || bug "an old branch is in the way of a new one"

# Was a bug: git looks for submodules at the old address before Caravel tells it the new one.
server top
put top f 1
at top submodule --quiet add $w/git/sub.git sub && push top
T="$G{path='$w/top', source='$w/git/top.git', submodules=true}"
run "1 changed" "$T"
mv $w/git/sub.git $w/git/sub2.git && at sub remote set-url origin $w/git/sub2.git && put sub s s2
git config -f $w/work/top/.gitmodules submodule.sub.url $w/git/sub2.git && at top submodule --quiet sync
git -C $w/work/top/sub pull -q origin trunk && push top
try "$T"
grep -q "1 changed" <<<"$out" || bug "a submodule that moved fails the run"
try "$T"

# Was a bug: a submodule that is gone stays, and is in the way of a folder of that name.
at top rm -q -f sub && at top commit -q -m rm && at top push -q origin HEAD:trunk
echo upload >$w/top/sub/upload
try "$T"
[ ! -e $w/top/sub/s ] || bug "a submodule that was removed stays"
[ "$(cat $w/top/sub/upload)" = upload ] || bug "deleted a file in a submodule that git does not know"
rm -r $w/top/sub
rm -rf $w/work/top/sub && put top sub/s plain
try "$T"
grep -q "1 changed" <<<"$out" || bug "a submodule that was removed is in the way"

# Was a bug: a local tag with the name of the branch stops all updates.
fresh
git -C $w/x tag trunk
put a file newest
try "$R, ref='trunk'}"
grep -q "1 changed" <<<"$out" || bug "a local tag hides the branch"

# Was a bug: a repository with SHA-256.
if git init -q --bare --object-format=sha256 $w/git/s.git 2>/dev/null; then
  git init -q --object-format=sha256 $w/work/s 2>/dev/null
  at s symbolic-ref HEAD refs/heads/trunk && git -C $w/git/s.git symbolic-ref HEAD refs/heads/trunk
  echo s >$w/work/s/s && at s add s && at s commit -q -m s && at s push -q $w/git/s.git HEAD:refs/heads/trunk
  try "$G{path='$w/s', source='$w/git/s.git'}"
  grep -q "1 changed" <<<"$out" || bug "no repositories with SHA-256"
fi

# Was a bug: a password in the address is in the report. The commit is there already, so nothing is asked of the server.
rm -rf $w/x
c=$(at a rev-parse HEAD)
run "1 changed" "$R, ref='$c'}"
try "$G{path='$w/x', source='https://calico:hunter2@localhost:1/a.git', ref='$c'}" --report $w/report.json
! grep -q hunter2 $w/report.json || bug "the report holds the password of the address"

# Was a bug: nothing has to be done, but it asks for git.
git=$(command -v git)
mv $git $git.away
try "$G{path='$w/none-here', ensure='absent'}"
mv $git.away $git
grep -q "1 unchanged" <<<"$out" || bug "absent fails without need"

# absent does not delete what git does not know, also what it ignores.
fresh; mkdir -p $w/x/up/loads $w/x/empty; echo 1 >"$w/x/up/loads/ä b"; echo ignored.log >>$w/x/.git/info/exclude
run "has files that are not in git: up/;" "$G{path='$w/x', ensure='absent'}"
rm -r $w/x/up; echo 1 >$w/x/ignored.log
run "has files that are not in git: ignored.log;" "$G{path='$w/x', ensure='absent'}" --check
for i in 1 2 3 4 5 6; do echo >$w/x/n$i; done; run "and 2 more" "$G{path='$w/x', ensure='absent'}"
[ -e $w/x/n6 ] || bug "deleted something"
rm $w/x/n? $w/x/ignored.log; run "1 changed" "$G{path='$w/x', ensure='absent'}"
fresh; echo 1 >$w/x/new; run "1 changed" "$G{path='$w/x', ensure='absent', force=true}"

# Some keep all of /etc in git.
run "holds the system" "$G{path='/etc', ensure='absent', force=true}" --check
ln -sfn / $w/root
run "holds the system" "$G{path='$w/root/etc', ensure='absent', force=true}"
[ -e /etc/passwd ] || bug "deleted /etc"
rm $w/root

# Was a bug: root read nothing in the checkout of another user, and did not say so.
fresh; chown -R worker $w/x
run "1 changed" "local r = $G.get{path='$w/x'} assert(r.branch == 'trunk' and #r.commit == 40, r.branch) caravel.core.Exec{command='true'}"

userdel -r worker 2>/dev/null || true
rm -rf $w
[ $bugs = 0 ] || fail "$bugs failures"
