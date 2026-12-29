#!/usr/bin/env bash
# Runs as root inside a test container: `expires` and `locked` of User, with real logins over sshd.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
twice() { run "1 changed" "$1"; run " 0 changed" "$1"; }
U=caravel.core.User
if command -v apt-get >/dev/null; then
  { apt-get install -y -q openssh-server openssh-client || { apt-get update -q && apt-get install -y -q openssh-server openssh-client; }; } >/dev/null 2>&1 </dev/null
else
  dnf install -y -q openssh-server openssh-clients >/dev/null 2>&1 </dev/null
fi
ssh-keygen -A >/dev/null
rm -rf /root/lk /run/nologin; mkdir -p /run/sshd /root/lk
ssh-keygen -q -t ed25519 -N '' -f /root/lk/key
end() { getent shadow "$1" | cut -d: -f8; }
hash_of() { getent shadow "$1" | cut -d: -f2; }
H='$6$saltsalt$qFmFH.bQmmtXzyBY0s9v7Oicd2z4XSIecDzlB5KiA2/jctKu9YterLp8wwnSq.qc.eoxqOmSuNp2xS0ktL3nh/'

run "1 changed" "$U{name='lena', password='$H'}"
install -d -o lena -g lena -m 700 /home/lena/.ssh
install -o lena -g lena -m 600 /root/lk/key.pub /home/lena/.ssh/authorized_keys

extra=; /usr/sbin/sshd -t -o PerSourcePenalties=no 2>/dev/null && extra="-o PerSourcePenalties=no"
# shellcheck disable=SC2086
for pam in yes no; do
  port=2230; [ $pam = yes ] || port=2231
  /usr/sbin/sshd $extra -p $port -o PidFile=/run/lk-$pam.pid -o UsePAM=$pam -o StrictModes=yes -o AuthorizedKeysFile=.ssh/authorized_keys
  for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/$port) 2>/dev/null && break; sleep 0.2; done
done
trap 'kill $(cat /run/lk-yes.pid /run/lk-no.pid) 2>/dev/null || true' EXIT
login() {
  [ "$(ssh -n -p "$1" -i /root/lk/key -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR lena@127.0.0.1 id -un 2>/dev/null)" = lena ]
}
can() { login 2230 || fail "$*: no login with PAM"; login 2231 || fail "$*: no login without PAM"; }
cannot() { ! login 2230 || fail "$*: a login with PAM"; ! login 2231 || fail "$*: a login without PAM"; }
can "a new user"

# What the docs say: a lock of the password alone does not stop a key where sshd uses PAM.
usermod -L lena; login 2230 || fail "usermod -L stops a key now: change the docs of locked"; usermod -U lena

run "1 would change" "$U{name='lena', locked=true}" --check
can "check mode"
twice "$U{name='lena', locked=true}"
cannot "locked"
[ "$(hash_of lena)" = "$H" ] || fail "the lock changed the password"
# The password and a lock do not get in each other's way.
run " 0 changed" "$U{name='lena', locked=true, password='$H'}"
run " 0 changed" "$U{name='lena', comment=''}"
cannot "locked, and not mentioned"
twice "$U{name='lena', locked=false}"
[ -z "$(end lena)" ] || fail "an end date is left: $(end lena)"
can "unlocked"
echo "  locked ok"

twice "$U{name='lena', expires='2020-01-31'}"
cannot "expired"
twice "$U{name='lena', expires='2099-06-30'}"
[ "$(end lena)" = 47297 ] || fail "wrong day: $(end lena)"
can "not expired"
# Locked, the end date waits, and comes back with the lock gone.
twice "$U{name='lena', expires='2099-06-30', locked=true}"
cannot "locked with an end date"
twice "$U{name='lena', expires='2099-06-30', locked=false}"
[ "$(end lena)" = 47297 ] || fail "the end date did not come back: $(end lena)"
twice "$U{name='lena', expires='never'}"
can "never"
# By today and tomorrow, as the last day is the one before.
run "1 changed" "$U{name='lena', expires='$(date -u +%F)'}"
! login 2230 || fail "a login on the day that it expires"
run "1 changed" "$U{name='lena', expires='$(date -u -d tomorrow +%F)'}"
can "expires tomorrow"
echo "  expires ok"

# A new user, also where the system has a default for new ones.
sed -i '/^EXPIRE=/d' /etc/default/useradd; echo EXPIRE=2030-01-01 >>/etc/default/useradd
twice "$U{name='n1', expires='never'}"; [ -z "$(end n1)" ] || fail "n1 ends: $(end n1)"
twice "$U{name='n2', locked=true, expires='2099-06-30'}"; [ "$(end n2)" = 1 ] || fail "n2 is not locked"
twice "$U{name='n3', locked=false}"; [ -z "$(end n3)" ] || fail "n3 ends: $(end n3)"
sed -i 's/^EXPIRE=.*/EXPIRE=/' /etc/default/useradd
# What the handle says, and another way to lock.
usermod --expiredate 0 n1 2>/dev/null || chage -E 0 n1
run "true nil" "local u = $U{name='n1'} print(tostring(u.locked) .. ' ' .. tostring(u.expires))"
run " 0 changed" "$U{name='n1', locked=true}"
run "false 2099-06-30" "local u = $U{name='lena', expires='2099-06-30'} print(tostring(u.locked) .. ' ' .. u.expires)"
echo "  new users and handles ok"

run "root cannot be locked" "$U{name='root', locked=true}"
run "expires must be a date" "$U{name='lena', expires='30.06.2027'}"
run "only remove_home" "$U{name='lena', ensure='absent', locked=true}"
sed -i '/^n1:/d' /etc/shadow
run "has no line in /etc/shadow" "$U{name='n1', locked=true}"
for u in lena n1 n2 n3; do userdel -r $u 2>/dev/null || true; done
echo "  mistakes ok"
