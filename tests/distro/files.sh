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
