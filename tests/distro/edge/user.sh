#!/usr/bin/env bash
# Runs as root inside a test container: more of Group and User, next to accounts.sh.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
run() {
  local want=$1 out
  printf '%s\n' "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} ${4:-} 2>&1) || true
  found "$want" || { echo "$out"; fail "expected '$want' from: $2"; }
}
G=caravel.core.Group U=caravel.core.User
H='$6$saltsalt$qFmFH.bQmmtXzyBY0s9v7Oicd2z4XSIecDzlB5KiA2/jctKu9YterLp8wwnSq.qc.eoxqOmSuNp2xS0ktL3nh/'
hash_of() { getent shadow "$1" | cut -d: -f2; }

# Names and values are never options or shell code; the tools decide on the rest.
run "not a valid user name" "$U{name='-r'}"
for c in '-x' '--shell' '$HOME `id` %s' 'Ünï, 日本' ' space '; do
  run "1 changed" "$U{name='odd', comment=[==[$c]==]}"
  run "0 changed" "$U{name='odd', comment=[==[$c]==]}"
  [ "$(getent passwd odd | cut -d: -f5)" = "$c" ] || fail "wrong comment for $c"
done
echo "  odd names and comments ok"

# Every kind of hash, and what is not one, which is not shown.
for h in '*' '!!' '$1$saltsalt$2vnaRpHa6Jxjz5n83ok8Z0' '$y$j9T$F5Jx5fExrKuPp53xLKQ..1$X3DX6M94c7o.9agCG9G317' \
  '$2b$05$abcdefghijklmnopqrstuuKd4YH5nZ7oT1g9Kq9lXv8r3h8m0eK2a' "!$H" "$H"; do
  run "1 changed" "$U{name='odd', password='$h'}"
  run "0 changed" "$U{name='odd', password='$h'}"
  [ "$(hash_of odd)" = "$h" ] || fail "wrong hash for $h"
done
run "takes a hash" "$U{name='odd', password='hunter2'}"
# Somebody locks the account by hand. Its aging is left alone.
chage -M 90 odd
usermod -L odd
run "1 changed" "$U{name='odd', password='$H'}"
[ "$(getent shadow odd | cut -d: -f5)" = 90 ] || fail "changed the aging"
# An account without a line in /etc/shadow.
sed -i '/^odd:/d' /etc/shadow
run "1 changed" "$U{name='odd', password='$H'}"
[ "$(hash_of odd)" = "$H" ] || fail "no hash in /etc/shadow"
echo "  hashes ok"

# While chpasswd runs, no process shows the hash.
mv /usr/sbin/chpasswd /usr/sbin/chpasswd.real
printf '#!/bin/bash\nsleep 0.3\nexec /usr/sbin/chpasswd.real "$@"\n' >/usr/sbin/chpasswd
chmod 755 /usr/sbin/chpasswd
echo "$U{name='odd', password='!$H'}" >/tmp/t.cvl
caravel apply /tmp/t.cvl --verbose --diff --output json --report /tmp/r.json >/tmp/out 2>&1 &
pid=$!
: >/tmp/seen
while kill -0 $pid 2>/dev/null; do
  for f in /proc/[0-9]*/cmdline /proc/[0-9]*/environ; do { tr '\0' ' ' <"$f"; echo; } 2>/dev/null || true; done >>/tmp/seen 2>/dev/null
done
wait $pid
mv /usr/sbin/chpasswd.real /usr/sbin/chpasswd
grep -q chpasswd /tmp/seen || fail "did not look while chpasswd ran"
! grep -q saltsalt /tmp/seen || fail "a process shows the hash"
! grep -q saltsalt /tmp/out /tmp/r.json || fail "the output shows the hash"
echo "  a hash stays hidden ok"

# A user with a running program: said by the tool, and nothing is half done.
setpriv --reuid=odd --regid=odd --clear-groups sleep 30 &
sleep 0.2
run "currently used by process" "$U{name='odd', ensure='absent', remove_home=true}"
kill $!
[ -d /home/odd ] || fail "deleted the home of a user in use"
sleep 0.2
run "1 changed" "$U{name='odd', ensure='absent', remove_home=true}"
echo "  running programs ok"

# Each of these was a bug, and runs on its own, so that all of them are seen.
bugs=0
known() { echo "FAIL: $1" >&2; bugs=$((bugs + 1)); }

# Was a bug: the hash ends up in /etc/passwd, which every user can read.
(
  useradd nosh
  sed -i '/^nosh:/d' /etc/shadow
  sed -i 's/^nosh:[^:]*:/nosh:*:/' /etc/passwd
  echo "$U{name='nosh', password='$H'}" >/tmp/t.cvl
  caravel apply /tmp/t.cvl >/dev/null 2>&1 || true
  ! grep -q saltsalt /etc/passwd || fail "wrote a hash to /etc/passwd"
) || known "a hash in /etc/passwd"
sed -i '/^nosh:/d' /etc/passwd

# Was a bug: a home that could not be made is never made, and later runs say that all is well (not on Ubuntu 22.04).
(
  echo x >/srv/notdir
  run "cannot create directory" "$U{name='half', home='/srv/notdir/half'}"
  rm /srv/notdir
  mkdir /srv/notdir # which useradd of RHEL 8 does not make
  caravel apply /tmp/t.cvl >/dev/null 2>&1 || true
  [ -d /srv/notdir/half ] || fail "no home, and no word about it"
) || known "a user without the home that was asked for"
userdel half 2>/dev/null || true
rm -rf /srv/notdir

# Was a bug: a new user gets memberships that an old user of that name left behind, in spite of exact_groups.
(
  groupadd left
  sed -i 's/^left:.*/&again/' /etc/group
  run "1 changed" "$U{name='again', groups={}, exact_groups=true}"
  [ "$(id -nG again)" = again ] || fail "is in: $(id -nG again)"
  run "0 changed" "$U{name='again', groups={}, exact_groups=true}"
) || known "exact_groups on a new user"
userdel -r again 2>/dev/null || true
groupdel left 2>/dev/null || true

# Was a bug: a group whose name is a number is taken for the ID of another group.
(
  groupadd -g 4100 other
  echo '4100:x:4001:' >>/etc/group
  run "1 changed" "$U{name='num', group='4100'}"
  [ "$(id -g num)" = 4001 ] || fail "is in the wrong group: $(id num)"
) || known "a group with a number for a name"
userdel -r num 2>/dev/null || true
sed -i '/^4100:/d' /etc/group
groupdel other 2>/dev/null || true

# Was a bug: a slash at the end of `home` is a change on every run (not on Ubuntu 22.04, Rocky 8 and 9).
(
  useradd -m slash
  run "1 changed" "$U{name='slash', home='/home/other/'}"
  run "0 changed" "$U{name='slash', home='/home/other/'}"
) || known "home with a slash at the end"
userdel slash 2>/dev/null || true
rm -rf /home/slash

# Was a bug: check mode refuses an ID that an earlier step frees.
(
  useradd -u 3000 before
  run "2 would change" "$U{name='before', ensure='absent'} $U{name='after', uid=3000}" --check
) || known "check mode and an ID that is freed"
userdel -r before 2>/dev/null || true

# What an old user of that name left.
groupadd -f left1; groupadd -f left2
gone() { userdel -r heir 2>/dev/null || true; sed -i -E 's/^(left[12]:.*):$/\1:heir/; s/^(left[12]:[^:]*:[^:]*):.*/\1:heir/' /etc/group; }
gone; run "gets the groups that an old user of that name was in: left1, left2" "$U{name='heir'}"
gone; run "was in: left2;" "$U{name='heir', groups={'left1'}}"
for code in "groups={'left1', 'left2'}" "groups={}, exact_groups=true"; do
  gone; echo "$U{name='heir', $code}" >/tmp/t.cvl; out=$(caravel apply /tmp/t.cvl 2>&1) || known "failed with $code"
  ! grep -q "old user" <<<"$out" || known "warned with $code"
done
userdel -r heir 2>/dev/null || true; groupdel left1; groupdel left2

# The primary group of a user cannot go, and check mode says so too, unless an earlier step removes the user.
G=caravel.core.Group; useradd owner1
for how in "" --check; do run "it is the primary group of the user \"owner1\"" "$G{name='owner1', ensure='absent'}" $how; done
getent group owner1 >/dev/null || fail "the group is gone"
both="$U{name='owner1', ensure='absent'} $G{name='owner1', ensure='absent'}"
run "2 would change" "$both" --check
run "User owner1 (removed)" "$both"; run "2 unchanged" "$both"

# A user from another service, as with LDAP.
if command -v apt-get >/dev/null; then
  { apt-get update -q && apt-get install -y -q libnss-extrausers; } </dev/null >/dev/null 2>&1 || fail "cannot install libnss-extrausers"
  cp /etc/nsswitch.conf /tmp/nsswitch; sed -i 's/^passwd:.*/passwd: files extrausers/' /etc/nsswitch.conf
  mkdir -p /var/lib/extrausers; echo 'remote:x:4321:100:Remote:/home/remote:/bin/sh' >/var/lib/extrausers/passwd
  run "0 changed" "$U{name='remote', shell='/bin/sh'}"
  run "is not a local user" "$U{name='remote', comment='x'}"
  run "is not a local user" "$U{name='remote', comment='x'}" --check
  run "is not a local user" "$U{name='remote', ensure='absent'}"
  cp /tmp/nsswitch /etc/nsswitch.conf
fi

[ $bugs = 0 ] || fail "$bugs failures"
