#!/usr/bin/env bash
# Runs as root inside a test container: File beyond what files.sh and history.sh cover.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
twice() { run "changed: " "$1"; run " 0 changed" "$1"; }
F=caravel.core.File
T=/srv/file-test
mkdir $T
id carol >/dev/null 2>&1 || useradd -m carol
id dave >/dev/null 2>&1 || useradd -m dave
as() { local user=$1; shift; setpriv "--reuid=$user" "--regid=$user" --clear-groups sh -c "$*"; }

# From every kind of thing to every other: it becomes what was declared, or nothing happens.
make() {
  case $1 in
    file) echo old >"$2" ;; dir) mkdir "$2" ;; full) mkdir "$2" && echo x >"$2/x" ;;
    link) ln -s /nowhere "$2" ;; pipe) mkfifo "$2" ;; device) mknod "$2" c 1 3 ;; none) ;;
  esac
}
kind() { [ -e "$1" ] || [ -L "$1" ] || { echo none; return; }; stat -c %F "$1"; }
for from in none file dir full link pipe device; do
  for to in "ensure='present', content='new'" "ensure='directory'" "ensure='link', target='/x'" "ensure='absent'"; do
    p=$T/kind
    make $from $p
    before=$(kind $p)
    case "$from $to" in
      none*absent*) want=" 0 changed" kind=none ;;
      full*absent*) want="is not empty" kind=directory ;;
      *absent*) want="1 changed" kind=none ;;
      none*present* | file*present*) want="1 changed" kind="regular file" ;;
      none*directory*) want="1 changed" kind=directory ;;
      dir*directory* | full*directory*) want=" 0 changed" kind=directory ;;
      none*link* | link*link*) want="1 changed" kind="symbolic link" ;;
      *) want="1 failed" kind=$before ;;
    esac
    run "$want" "$F{path='$p', $to}"
    [ "$(kind $p)" = "$kind" ] || fail "$from with $to became $(kind $p)"
    rm -rf $p
  done
done
echo "  changes between types ok"

# Names and values that a shell or an option parser could take for something else.
mkdir $T/names
for name in ' a ' "q'q" '$(touch oops)' '`touch oops`' ';x' '-rf' '--help' '%s' '*' '\\' 'é' $'a\nb'; do
  p="$T/names/$name"
  printf 'local f = %s{path=[==[%s]==], content=[==[%s]==], validate="test -s %%s", mode="0600"}' "$F" "$p" "$name" >/tmp/t.cvl
  caravel apply /tmp/t.cvl >/dev/null || fail "the name '$name'"
  [ "$(cat "$p")" = "$name" ] || fail "the content of '$name'"
  caravel apply /tmp/t.cvl | grep -q " 0 changed" || fail "'$name' changed again"
done
[ "$(find $T/names -type f -printf x | wc -c)" = 12 ] || fail "made something else too"
twice "$F{path='$T/copy', ensure='directory', source='$T/names', purge=true}"
diff -r $T/names $T/copy || fail "copied something else"
echo "  odd names ok"

# A failure in the middle leaves the old file, and the next run recovers.
mkdir $T/small
mount -t tmpfs -o size=64k tmpfs $T/small
echo old >$T/small/f
head -c 200000 /dev/zero >$T/large
run "No space left" "$F{path='$T/small/f', source='$T/large'}"
[ "$(cat $T/small/f; ls -A $T/small)" = "old
f" ] || fail "a full disk damaged the file"
mount -o remount,size=1m $T/small
twice "$F{path='$T/small/f', source='$T/large'}"
umount $T/small
echo old >$T/v
run "validation failed" "$F{path='$T/v', content='new', validate='grep old %s'}"
[ "$(cat $T/v)" = old ] || fail "put rejected content in place"
echo "  recovering ok"

# Purging stops at a folder that is mounted from the same disk, also by way of a link.
mkdir -p $T/src $T/outside $T/dst/old/bound
echo a >$T/src/a
echo keep >$T/outside/f
mount --bind $T/outside $T/dst/old/bound
ln -s $T $T-link
run "it is a mount point" "$F{path='$T-link/dst', ensure='directory', source='$T/src', purge=true}"
[ -e $T/outside/f ] || fail "purged what was mounted"
umount $T/dst/old/bound
twice "$F{path='$T-link/dst', ensure='directory', source='$T/src', purge=true}"
# Was a bug: something that is a mount point itself was emptied.
mkdir $T/dst/bound; touch $T/dst/one
mount --bind $T/outside $T/dst/bound
for more in "" --check; do run "it is a mount point" "$F{path='$T/dst', ensure='directory', source='$T/src', purge=true}" $more; done
[ -e $T/outside/f ] || fail "emptied a mount"
umount $T/dst/bound
mount --bind $T/outside/f $T/dst/one
for more in "" --check; do run "it is a mount point" "$F{path='$T/dst', ensure='directory', source='$T/src', purge=true}" $more; done
umount $T/dst/one
echo "  mounts ok"

# Every old version comes back.
for mode in 0644 0000 6711; do
  for owner in root carol 54321; do
    for how in "ensure='absent'" "content='new', owner='dave', group='dave', mode='0600'"; do
      head -c 5000 /dev/urandom >$T/h
      chown $owner:$owner $T/h
      chmod $mode $T/h
      before=$(stat -c '%u %g %a' $T/h; sha256sum <$T/h)
      hash=$(sha256sum <$T/h | cut -c1-64)
      run "1 changed" "$F{path='$T/h', $how}"
      caravel history restore "$hash" >/dev/null
      [ "$(stat -c '%u %g %a' $T/h; sha256sum <$T/h)" = "$before" ] || fail "restored $mode $owner wrongly"
      rm $T/h
    done
  done
done
echo "  history ok"

bugs=0
bug() { echo "FAIL: $*"; bugs=$((bugs + 1)); }
quiet() { echo "$1" >/tmp/t.cvl; caravel apply /tmp/t.cvl 2>&1 || true; }

# Was a bug: a user swaps a file for a link while it is read, and gets a copy of any file of root.
echo top-secret >/etc/file-test-secret
chmod 600 /etc/file-test-secret
case $(uname -m) in x86_64) nr=316 ;; *) nr=276 ;; esac
py=$(command -v python3 || ls /usr/libexec/platform-python 2>/dev/null || true)
if [ -n "$py" ]; then
  swap() { exec setpriv --reuid=carol --regid=carol --clear-groups "$py" -c "
import ctypes, time
libc, end = ctypes.CDLL(None), time.time() + 20
while time.time() < end: libc.syscall($nr, -100, b'/home/carol/r/f', -100, b'/home/carol/r/g', 2)"; }
else
  swap() { exec setpriv --reuid=carol --regid=carol --clear-groups perl -e "
my (\$f, \$g, \$end) = ('/home/carol/r/f', '/home/carol/r/g', time + 20);
while (time < \$end) { syscall($nr, -100, \$f, -100, \$g, 2) }"; }
fi
as carol 'mkdir ~carol/r && echo mine >~carol/r/f && ln -s /etc/file-test-secret ~carol/r/g'
swap &
swapper=$!
for i in $(seq 1000); do
  quiet "caravel.core.FileLine{path='/home/carol/r/f', line='x$i'}" >/dev/null
  # Only a copy counts: carol cannot read it through the link.
  if as carol 'cat ~carol/r/f ~carol/r/g 2>/dev/null || true' | grep -q top-secret; then
    bug "after $i runs, a user can read a private file of root"
    break
  fi
done
kill $swapper 2>/dev/null || true
wait $swapper 2>/dev/null || true
rm -rf /home/carol/r

# Was a bug: a download without Content-Length is an empty file on Debian and Ubuntu.
if [ -n "$py" ]; then
  "$py" -c "
import socket
s = socket.socket(); s.setsockopt(1, 2, 1); s.bind(('127.0.0.1', 8099)); s.listen(5)
while True:
    c, _ = s.accept(); c.recv(9999); c.sendall(b'HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello\n'); c.close()" &
else
  perl -MIO::Socket::INET -e '
my $s = IO::Socket::INET->new(LocalAddr => "127.0.0.1:8099", Listen => 5, ReuseAddr => 1) or die;
while (my $c = $s->accept) { sysread $c, my $x, 9999; print $c "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello\n"; close $c }' &
fi
server=$!
sleep 1
hello=$(echo hello | sha256sum | cut -c1-64)
quiet "$F{path='$T/dl', source='http://localhost:8099/f', sha256='$hello'}" >$T/out
# The program of apt cannot do it, and has to say so. curl can.
if ! command -v curl >/dev/null; then
  grep -q "works if curl is installed" $T/out && [ ! -e $T/dl ] || bug "a download without Content-Length and curl: $(head -1 $T/out)"
  apt-get install -y -q curl >/dev/null 2>&1
  quiet "$F{path='$T/dl', source='http://localhost:8099/f', sha256='$hello'}" >$T/out
fi
[ "$(cat $T/dl)" = hello ] || bug "a download without Content-Length: $(grep -o 'its sha256 is .\{12\}' $T/out || head -1 $T/out)"
kill $server
wait $server 2>/dev/null || true

# Was a bug: a replaced file gets the default ACL of its folder, which gives others rights they did not have.
mkdir $T/acl
echo old >$T/acl/f
chmod 640 $T/acl/f
setfacl -d -m u:dave:r $T/acl
as dave "cat $T/acl/f" 2>/dev/null && fail "dave can read it already"
quiet "$F{path='$T/acl/f', content='private'}" >/dev/null
[ "$(cat $T/acl/f)" = private ] || bug "did not replace a file with a default ACL"
if as dave "cat $T/acl/f" >/dev/null 2>&1; then bug "replacing a file lets another user read it"; fi

# Was a bug: a name that is not UTF-8 in a purged folder turns off the history for the rest of the run.
mkdir $T/purged
touch $T/purged/$'\xff'
echo precious >$T/precious
quiet "$F{path='$T/purged', ensure='directory', source='$T/src', purge=true}
$F{path='$T/precious', content='new'}" >/dev/null
caravel history $T/precious 2>/dev/null | grep -q replaced || bug "a name that is not UTF-8 stops the history"

# Was a bug: purge deletes its own source.
mkdir -p $T/own/src
echo a >$T/own/src/a
quiet "$F{path='$T/own', ensure='directory', source='$T/own/src', purge=true}" >/dev/null
[ -e $T/own/src/a ] || bug "purge deleted its own source"

# Was a bug: a folder copied into itself grows with every run.
mkdir $T/self
echo a >$T/self/a
for i in 1 2 3; do quiet "$F{path='$T/self/copy', ensure='directory', source='$T/self'}" >/dev/null; done
[ ! -e $T/self/copy/copy ] || bug "a folder is copied into itself, deeper every run"

# Was a bug: the same file by another path is not noticed, so a purge deletes what is declared, every run.
code="$F{path='$T-link/dst', ensure='directory', source='$T/src', purge=true}
$F{path='$T/dst/mine', content='x'}"
quiet "$code" >/dev/null
quiet "$code" | grep -q " 0 changed\|is purged" || bug "a purge by way of a link deletes a declared file, every run"

# Was a bug: nor are files of other resources.
mkdir -p /etc/sysctl.d
cp -a /etc/sysctl.d $T/sysctl
code="$F{path='/etc/sysctl.d', ensure='directory', source='$T/sysctl', purge=true}
caravel.core.Sysctl{name='net.ipv4.tcp_keepalive_intvl', value='71'}"
quiet "$code" >/dev/null
quiet "$code" | grep -q " 0 changed\|is purged" || bug "a purge deletes the file of a Sysctl, every run"
quiet "caravel.core.Sysctl{name='net.ipv4.tcp_keepalive_intvl', ensure='absent'}" >/dev/null

# Was a bug: if copying a folder fails after some changes, on_change never runs.
mkdir -p $T/part/busy
mount --bind $T/outside $T/part/busy
code="$F{path='$T/part', ensure='directory', source='$T/src', purge=true, on_change=function() print('reacted') end}"
quiet "$code" >$T/out
umount $T/part/busy
rmdir $T/part/busy
quiet "$code" >>$T/out
grep -q reacted $T/out || bug "on_change is forgotten when a folder is copied in part"

# Was a bug: a folder whose owner could not be set stays 0700, and no later run notices.
as carol "echo \"$F{path='/home/carol/d', ensure='directory', owner='root'}\" >~carol/d.cvl; HOME=/home/carol caravel apply ~carol/d.cvl" >/dev/null 2>&1 || true
as carol "echo \"$F{path='/home/carol/d', ensure='directory'}\" >~carol/d.cvl; HOME=/home/carol caravel apply ~carol/d.cvl" >/dev/null 2>&1 || true
[ "$(stat -c %a /home/carol/d)" = 755 ] || bug "a folder made in a run that failed keeps mode $(stat -c %a /home/carol/d)"

# Was a bug: --diff shows content that is about to be private.
quiet "" >/dev/null
echo "$F{path='$T/private', content='password=x', mode='0600'}" >/tmp/t.cvl
if caravel apply /tmp/t.cvl --check --diff 2>&1 | grep -q password; then bug "--diff shows a new file with mode 0600"; fi

# force: whatever is there gives way, in one run, and a second run changes nothing.
export HOME=/root
for from in file dir full link pipe; do
  for to in "content='new'" "ensure='directory'" "ensure='link', target='/there'" "ensure='absent'" "ensure='directory', source='$T/src'"; do
    rm -rf $T/w; make $from $T/w
    # Nothing to replace: it is a folder already.
    case "$from $to" in "dir ensure='directory'" | "full ensure='directory'") run " 0 changed" "$F{path='$T/w', force=true, $to}"; continue ;; esac
    twice "$F{path='$T/w', force=true, $to}"
    [ -z "$(find $T -maxdepth 1 -name '.caravel-*')" ] || fail "$from, $to: left something behind"
  done
done
diff -r --no-dereference $T/src $T/w || bug "a folder that replaced a pipe is not a copy"
# In a folder that is copied: a file for a folder with content, and the other way around.
rm -rf $T/fs $T/w; mkdir -p $T/fs/a/b $T/w/c; echo 1 >$T/fs/a/b/x; echo 2 >$T/fs/c; echo old >$T/w/a; echo old >$T/w/c/keepsake
code="$F{path='$T/w', ensure='directory', source='$T/fs', purge=true, force=true}"
run "is a file, not a directory" "${code/, force=true/}"
[ "$(cat $T/w/a)" = old ] || fail "changed something without force"
run "would change" "$code" --check; twice "$code"
diff -r $T/fs $T/w || fail "not a copy"
caravel history $T/w/c/keepsake | grep -q . || fail "the history does not have what force deleted"
# What cannot be deleted, or fails, leaves everything as it was.
rm -rf $T/w; mkdir -p $T/w/mnt; echo keep >$T/w/mine; mount -t tmpfs none $T/w/mnt
for to in "content='x'" "ensure='absent'"; do run "mount point" "$F{path='$T/w', force=true, $to}"; [ "$(cat $T/w/mine)" = keep ] || fail "deleted something"; done
umount $T/w/mnt
run "validation failed" "$F{path='$T/w', force=true, content='x', validate='false %s'}"
[ "$(cat $T/w/mine)" = keep ] || fail "did not put the folder back"
run "/ holds the system" "$F{path='//', force=true, ensure='absent'}"
# A link of someone else is replaced itself, and not what it leads to.
echo safe >$T/victim; rm -rf $T/w; ln -s $T/victim $T/w
twice "$F{path='$T/w', force=true, content='mine'}"
[ "$(cat $T/victim) $(cat $T/w)" = "safe mine" ] || fail "wrote through a link"

# Numbers as owner and group, with and without a user of that number.
rm -rf $T/w
twice "$F{path='$T/w', owner=54321, group='54322'}"; [ "$(stat -c %u:%g $T/w)" = 54321:54322 ] || fail "wrong numbers"
twice "$F{path='$T/w', owner=$(id -u carol)}"; [ "$(stat -c %U $T/w)" = carol ] || fail "wrong owner"
run " 0 changed" "$F{path='$T/w', owner='carol'}"
run "too high" "$F{path='$T/w', owner=4294967295}"; run "negative" "$F{path='$T/w', owner=-1}"
run "does not exist" "$F{path='$T/w', owner='4294967295'}"
run "a name or a number" "$F{path='$T/w', owner=true}"

# A copied folder: what can be executed in the source can be in the copy. A File of its own can say more.
rm -rf $T/x $T/w; mkdir $T/x; echo 1 >$T/x/run; echo 1 >$T/x/data; chmod 755 $T/x/run; chmod 644 $T/x/data
code="$F{path='$T/w', ensure='directory', source='$T/x'}"
twice "$code"; [ "$(stat -c %a $T/w/run $T/w/data | xargs)" = "755 644" ] || fail "wrong modes for new files"
chmod 640 $T/w/run; chmod 600 $T/w/data; twice "$code"; echo 2 >$T/x/run; twice "$code"
[ "$(stat -c %a $T/w/run $T/w/data | xargs)" = "750 600" ] || fail "changed more than the right to execute"
chmod 755 $T/w/data; run " 0 changed" "$code"; [ "$(stat -c %a $T/w/data)" = 755 ] || fail "undid a mode"
twice "$F{path='$T/w', ensure='directory', source='$T/x', mode='0600'}"

# Folders of the system, also behind a link. Only with --check, in case it is not refused one day.
for path in /usr /etc //usr/ /usr/lib64 /usr/sbin /var/lib; do run "holds the system" "$F{path='$path', ensure='absent', force=true}" --check; done
mkdir $T/etc-parent; ln -s / $T/etc-parent/root
run "holds the system" "$F{path='$T/etc-parent/root/etc', ensure='absent', force=true}" --check
run "holds the system" "$F{path='$T/etc-parent/root/etc', ensure='link', target='/srv', force=true}" --check
# A purge empties the folder that a link leads to. /var/run is a link everywhere.
rm -rf $T/x $T/w; mkdir $T/x $T/w; echo 1 >$T/x/f
purge() { echo "$F{path='$1', ensure='directory', source='$T/x', purge=true}"; }
ln -s /root $T/to-root; ln -s / $T/to-all
for path in /var/run $T/to-root $T/to-all/root $T/to-all/var/lib $T/etc-parent/root/etc; do
  run "holds the system" "$(purge $path)" --check
done
run "$T/to-root leads to /root, which holds the system" "$(purge $T/to-root)" --check
# Any other folder can be purged through a link, but not with what is declared in it by its real name.
echo old >$T/w/old; ln -s $T/w $T/to-w
twice "$(purge $T/to-w)"; [ "$(ls $T/w)" = f ] || fail "did not purge through a link"
run "is purged" "$F{path='$T/w/mine', content='x'} $(purge $T/to-w)"

# `keep`, and a purge without a source. What the check says is what the real run does.
K=$T/keep
keep() { echo "$F{path='$1', ensure='directory', purge=true, keep={$2}}"; }
same() { # MANIFEST: --check changes nothing and says the same as the real run, after which nothing is left to do.
  local before said
  before=$(find $K -printf '%p %y %l %T@\n' | sort); run "would change" "$1" --check
  [ "$(find $K -printf '%p %y %l %T@\n' | sort)" = "$before" ] || fail "--check changed something"
  said=$(grep -o "File $K.*" <<<"$out"); run "1 changed" "$1"; found "$said" || fail "check said '$said', not: $out"
  run " 0 changed" "$1"
}
for path in /etc //usr/ /var/run $T/to-root $T/to-all/var/lib $T/etc-parent/root/etc; do
  for what in "" "'hosts'"; do run "holds the system" "$(keep $path "$what")" --check; done
done
mkdir -p $K/sub/deep $K/data $T/behind; echo 1 | tee $K/mine $K/old $K/sub/mine $K/sub/old $K/sub/deep/old $T/behind/f >/dev/null
ln -s $T/behind $K/link; ln -s $T/behind $K/other; mkfifo $K/pipe $K/sub/pipe; touch $K/$'new\nline' $K/$'esc\e[31m' $K/$'\xff'
same "$(keep $K "'mine', '$K/sub/mine', 'link', 'sub/pipe', 'new\\nline', 'data/none'")"
[ "$(cd $K; find . -print0 | sort -z | tr '\n\0' '  ')" = ". ./data ./link ./mine ./new line ./sub ./sub/mine ./sub/pipe " ] || fail "left: $(find $K)"
[ -e $T/behind/f ] || fail "deleted what is behind a link"
caravel history $K/sub/deep/old | grep -q deleted || fail "not in the history"

# Links of somebody else: never followed, and not a way to have something deleted.
mkdir $T/theirs; chown carol $T/theirs; as carol "mkdir $T/theirs/w; echo 1 >$T/theirs/w/old; ln -s $T/behind $T/theirs/w/sub; ln -s w $T/theirs/l"
run "another user could have made" "$(keep $T/theirs/l "")"
run "1 changed" "$(keep $T/theirs/w "'sub/x'")"
[ "$(ls $T/theirs/w)" = sub ] && [ -e $T/behind/f ] || fail "followed a link of somebody else"

# What is mounted stays if it is in the list, and is an error otherwise. So is a folder above an entry.
mount -t tmpfs none $K/data; echo 1 | tee $K/data/a $K/data/b >/dev/null
run " 0 changed" "$(keep $K "'mine', 'sub', 'link', 'new\\nline', 'data'")"
for more in "" --check; do
  run "it is a mount point" "$(keep $K "'mine', 'sub', 'link', 'new\\nline'")" $more
  run "it is a mount point" "$(keep $K "'mine', 'sub', 'link', 'new\\nline', 'data/a'")" $more
done
[ -e $K/data/b ] || fail "purged what is mounted"
umount $K/data

# What a package put there, and a resource that is no File.
run "is purged" "$(keep /etc/cron.d "") caravel.core.Cron{name='kept', command='true', schedule='0 3 * * *'}" --check
mkdir -p $K/etc; same "$(keep $K "")"; [ -z "$(ls -A $K)" ] || fail "an empty list keeps something"
rm -rf $K; run "(created)" "$(keep $K "")"; [ -d $K ] || fail "did not make the folder"

[ $bugs = 0 ] || fail "$bugs bugs"
rm -rf $T $T-link /etc/file-test-secret
userdel -r carol 2>/dev/null || true
userdel -r dave 2>/dev/null || true
