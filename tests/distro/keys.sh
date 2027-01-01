#!/usr/bin/env bash
# Runs as root inside a test container with systemd: AuthorizedKey, with real logins.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
K=caravel.core.AuthorizedKey U=caravel.core.User L=caravel.core.FileLine

if command -v apt-get >/dev/null; then
  apt-get install -y -q openssh-server openssh-client >/dev/null 2>&1
else
  dnf install -y -q openssh-server openssh-clients >/dev/null 2>&1
fi
ssh-keygen -A >/dev/null
mkdir -p /run/sshd /root/k
for k in one two three; do ssh-keygen -q -t ed25519 -N '' -C "$k@test" -f /root/k/$k; done
ssh-keygen -q -t rsa -b 2048 -N '' -C rsa@test -f /root/k/rsa
one=$(cat /root/k/one.pub) two=$(cat /root/k/two.pub) three=$(cat /root/k/three.pub) rsa=$(cat /root/k/rsa.pub)
login() {
  ssh -p 2222 -i "/root/k/$1" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR kim@127.0.0.1 id -un 2>/dev/null
}
can() { [ "$(login "$1")" = kim ] || fail "$1 cannot log in"; }
cannot() { [ -z "$(login "$1")" ] || fail "$1 can log in"; }
start() {
  [ -f /run/test-sshd.pid ] && kill "$(cat /run/test-sshd.pid)" && sleep 0.5
  /usr/sbin/sshd -p 2222 -o PidFile=/run/test-sshd.pid
  sleep 0.5
}
start

# In the home directory of a new user, who has no password.
run "2 would change" "$U{name='kim'} $K{user='kim', key='$one'}" --check
found "AuthorizedKey kim: one@test (created)" || fail "check says something else than the real run: $out"
run "user \"kim\" does not exist" "$K{user='kim', key='$one'}"
run "2 changed" "$U{name='kim'} $K{user='kim', key='$one'}"
found "AuthorizedKey kim: one@test (created)" || fail "not created: $out"
run "0 changed" "$K{user='kim', key='$one'}"
[ "$(stat -c '%U %G %a' /home/kim/.ssh /home/kim/.ssh/authorized_keys | tr '\n' ' ')" = "kim kim 700 kim kim 600 " ] ||
  fail "wrong owner or mode"
can one; cannot two
run "AuthorizedKey kim (2 added)" "$K{user='kim', key={'$two', '$rsa'}}"
can one; can two; can rsa
echo "  home directory ok"

# Loose permissions, which sshd would refuse, are put right.
chmod 777 /home/kim/.ssh; cannot one
run "1 changed" "$K{user='kim', key='$one'}"
can one

run "1 changed" "$K{user='kim', key={'$two'}, exact=true}"
can two; cannot one; cannot rsa
run "1 changed" "$K{user='kim', key='$two', ensure='absent'}"
cannot two
run "0 changed" "$K{user='kim', key='$two', ensure='absent'}"
run "1 unchanged, 1 changed" "$K{user='kim', key='$one'} $K{user='kim', key='$one'}"
run "exact" "$K{user='kim', key={'$two'}, exact=true} $K{user='kim', key='$one'}"
run "3 unchanged, 0 would change" "$K{user='kim', key='$one'} $K{user='kim', key={'$one'}, exact=true} $K{user='kim', key='$one'}" --check
run "exact would remove it" "$K{user='kim', key='$one'} $K{user='kim', key={'$two'}, exact=true}"
echo "  exact and absent ok"

# Where only root can change them. The setting must not end up in a Match block.
printf '\nMatch User nobody\n  X11Forwarding no\n' >>/etc/ssh/sshd_config
run "2 changed" "caravel.core.File{path='/etc/ssh/keys', ensure='directory'}
$L{path='/etc/ssh/sshd_config', line='AuthorizedKeysFile /etc/ssh/keys/%u', match='^#?AuthorizedKeysFile', before='^Match', validate='/usr/sbin/sshd -t -f %s'}"
run "1 changed" "$L{path='/etc/ssh/sshd_config', line='MaxAuthTries 5', before='^Match', validate='/usr/sbin/sshd -t -f %s'}"
sed '/^Match/,$d' /etc/ssh/sshd_config | grep -q '^MaxAuthTries 5' || fail "added in the Match block"
start
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', owner='root', key='$three'}"
[ "$(stat -c '%U %a' /etc/ssh/keys/kim)" = "root 644" ] || fail "wrong owner or mode"
can three; cannot one
groupadd readers; usermod -aG readers kim
C="$K{user='kim', path='/etc/ssh/keys/kim', owner='root', key='$three', group='readers', mode='0640'}"
run "1 changed" "$C"
run "0 changed" "$C"
[ "$(stat -c '%U %G %a' /etc/ssh/keys/kim)" = "root readers 640" ] || fail "wrong declared permissions"
can three
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', key='$three', ensure='absent'}"
[ "$(stat -c '%U %G %a' /etc/ssh/keys/kim)" = "root readers 640" ] || fail "removing a key changed permissions"
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', owner='root', key='$three'}"
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', key='$three'}"
[ "$(stat -c '%U %G %a' /etc/ssh/keys/kim)" = "kim kim 600" ] || fail "the user should own the file by default"
can three
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', owner='root', key='$three'}"
su kim -c 'echo x >>/etc/ssh/keys/kim' 2>/dev/null && fail "the user can add keys"
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', owner='root', key={}, exact=true}"
cannot three
echo "  keys only root can change ok"

# A user's links are not followed, and a removed user's keys can still be removed.
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', owner='root', key='$three'}"
rm -r /home/kim/.ssh; mkdir /etc/victim
su kim -c 'ln -s /etc/victim ~/.ssh'
run "symlink" "$K{user='kim', key='$one'}"
[ -z "$(ls -A /etc/victim)" ] || fail "wrote through a link"
# systemd keeps a program running for a while after the last login.
loginctl terminate-user kim 2>/dev/null || true
for _ in $(seq 40); do pgrep -u kim >/dev/null || break; sleep 0.5; done
run "1 changed" "$U{name='kim', ensure='absent', remove_home=true}"
run "1 changed" "$K{user='kim', path='/etc/ssh/keys/kim', key='$three', ensure='absent'}"
run "0 changed" "$K{user='kim', key='$three', ensure='absent'}"
echo "  links and removed users ok"
kill "$(cat /run/test-sshd.pid)"
