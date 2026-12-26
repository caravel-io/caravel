#!/usr/bin/env bash
# Runs as root inside a test container: File where an unprivileged user owns directories.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} ${4:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
  ! grep -qF "/proc/self" <<<"$out" || { echo "$out"; fail "shows an internal path"; }
}
F=caravel.core.File
refused="another user could have made"

useradd -m alice
as_alice() { su alice -c "$1"; }
mkdir -p /etc/target/dir
echo keep >/etc/target/file
as_alice 'ln -s /etc/target /home/alice/app'

run "$refused" "$F{path='/home/alice/app/dir', ensure='directory', owner='alice'}"
[ "$(stat -c %U /etc/target/dir)" = root ] || fail "gave a system directory away"
run "$refused" "$F{path='/home/alice/app/new', content='x', owner='alice'}"
[ ! -e /etc/target/new ] || fail "wrote through a link"
run "$refused" "$F{path='/home/alice/app/file', ensure='absent'}"
[ -e /etc/target/file ] || fail "deleted through a link"
run "$refused" "$F{path='/home/alice/app/link', ensure='link', target='/x'}"
[ ! -L /etc/target/link ] || fail "linked through a link"
run "$refused" "$F{path='/home/alice/app/file', content='x'}" --check --diff
echo "  a user's links are refused ok"

# A link root made is no better where the user could have put it there.
ln -s /etc/target /home/alice/root-made
run "$refused" "$F{path='/home/alice/root-made/new', content='x'}"

run "$refused" "caravel.core.FileLine{path='/home/alice/app/file', line='x'}"
[ "$(cat /etc/target/file)" = keep ] || fail "edited a line through a link"

# The contents behind a link are not shown.
echo private-text >/etc/target/private
chmod 600 /etc/target/private
as_alice 'ln -s /etc/target/private /home/alice/rc'
echo "$F{path='/home/alice/rc', content='x'}" >/tmp/t.cvl
caravel apply /tmp/t.cvl --check --diff 2>&1 | grep private-text && fail "--diff showed a private file"
echo "  private files are not shown ok"

# What is safe still works: real directories of the user, and links only root can make.
run "3 changed" "
$F{path='/home/alice/real', ensure='directory', owner='alice', mode='0700'}
$F{path='/home/alice/real/f', content='x', owner='alice', validate='test -s %s'}
$F{path='/home/alice/real/l', ensure='link', target='f', owner='alice'}"
[ "$(stat -c '%U %a' /home/alice/real/f)" = "alice 644" ] || fail "wrong owner or mode"
[ "$(readlink /home/alice/real/l)" = f ] || fail "wrong link"
ls -A /home/alice/real | grep -q '^\.' && fail "left a temporary file"
run "1 changed" "$F{path='/var/run/caravel-test', content='x'}"
[ -f /run/caravel-test ] || fail "did not follow /var/run"
ln -s /etc/target /srv/link
run "1 changed" "$F{path='/srv/link/ok', content='x'}"
run "1 changed" "$F{path='/tmp/shared', content='x'}"
echo "  ordinary paths ok"

# Copying a folder into a directory a user owns, and purging it.
mkdir -p /tmp/src/sub && echo a >/tmp/src/a && echo b >/tmp/src/sub/b
C="$F{path='/home/alice/copy', ensure='directory', source='/tmp/src', owner='alice', mode='0640', purge=true}"
run "1 changed" "$C"
[ "$(stat -c '%U %a' /home/alice/copy/sub /home/alice/copy/sub/b | tr '\n' ' ')" = "alice 750 alice 640 " ] ||
  fail "wrong owner or mode in a copied folder"
run "0 changed" "$C"
as_alice 'rm -r ~/copy/sub && ln -s /etc/target ~/copy/sub && ln -s /etc/target ~/copy/extra'
run "is a symlink; remove it first" "$C"
as_alice 'rm ~/copy/sub'
run "1 changed" "$C"
[ ! -L /home/alice/copy/extra ] || fail "did not purge a link"
[ -e /etc/target/file ] || fail "purged through a link"
as_alice 'mv ~/copy ~/moved && ln -s /etc/target ~/copy'
run "is a symlink" "$C"
# Even if the directory it leads to already has the declared settings.
run "$refused" "$F{path='/home/alice/copy', ensure='directory', source='/tmp/src', purge=true}"
[ -e /etc/target/file ] || fail "purged through a link"
[ ! -e /etc/target/a ] || fail "copied through a link"
as_alice 'rm ~/copy && mv ~/moved ~/copy'
mkdir -p /home/alice/copy/old/mounted
if mount -t tmpfs none /home/alice/copy/old/mounted 2>/dev/null; then
  touch /home/alice/copy/old/mounted/data
  run "it is a mount point" "$C"
  [ -e /home/alice/copy/old/mounted/data ] || fail "purged a mounted filesystem"
  umount /home/alice/copy/old/mounted
fi
run "1 changed" "$C"
[ ! -e /home/alice/copy/old ] || fail "did not purge a directory"
echo "  copying and purging a folder ok"

# A Caravel.toml that someone left in a shared folder must not decide what root runs.
as_alice 'mkdir -p /tmp/planted && printf "[dependencies]\nx = { path = \"planted\" }\n" >/tmp/Caravel.toml'
run "/tmp/Caravel.toml decides which code runs, but belongs to another user" "print('ran')"
chown root /tmp/Caravel.toml
run "module x in Caravel.toml" "print('ran')"
rm -r /tmp/Caravel.toml /tmp/planted
run "0 changed" "print('ran')"
echo "  a planted project ok"
