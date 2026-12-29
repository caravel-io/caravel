#!/usr/bin/env bash
# Runs as root inside a test container: AuthorizedKey beyond what keys.sh covers, with real logins.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
twice() { run "1 changed" "$1"; run " 0 changed" "$1"; }
K=caravel.core.AuthorizedKey

# Not from standard input, which may be this script.
if command -v apt-get >/dev/null; then
  { apt-get install -y -q openssh-server openssh-client || { apt-get update -q && apt-get install -y -q openssh-server openssh-client; }; } >/dev/null 2>&1 </dev/null
else
  dnf install -y -q openssh-server openssh-clients perl-interpreter >/dev/null 2>&1 </dev/null
fi
ssh-keygen -A >/dev/null
rm -rf /root/ak /run/nologin && mkdir -p /run/sshd /root/ak /etc/ssh/ak
for k in one two ca cert; do ssh-keygen -q -t ed25519 -N '' -C "$k@test" -f /root/ak/$k; done
ssh-keygen -q -t rsa -b 2048 -N '' -C rsa@test -f /root/ak/rsa
for bits in 256 384 521; do ssh-keygen -q -t ecdsa -b $bits -N '' -C "ec$bits@test" -f /root/ak/ec$bits; done
ssh-keygen -q -s /root/ak/ca -I test -n lena /root/ak/cert.pub
for user in lena moe; do id $user >/dev/null 2>&1 || useradd -m $user; usermod -p '*' $user; done
pub() { cat "/root/ak/$1.pub"; }
one=$(pub one) two=$(pub two) ca=$(pub ca)
blob=$(cut -d' ' -f2 /root/ak/one.pub)
D=/home/lena/.ssh F=/home/lena/.ssh/authorized_keys
# Newer versions refuse a while after failed logins.
extra=; /usr/sbin/sshd -t -o PerSourcePenalties=no 2>/dev/null && extra="-o PerSourcePenalties=no"
start() {
  if [ -f /run/ak-sshd.pid ]; then kill "$(cat /run/ak-sshd.pid)" 2>/dev/null || true; sleep 0.5; fi
  # shellcheck disable=SC2086
  /usr/sbin/sshd $extra -p 2224 -o PidFile=/run/ak-sshd.pid -o UsePAM=no -o StrictModes=yes "$@"
  for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/2224) 2>/dev/null && return; sleep 0.2; done
  fail "sshd did not start"
}
start -o 'AuthorizedKeysFile=.ssh/authorized_keys /etc/ssh/ak/%u'
login() {
  [ "$(ssh -n -p 2224 -i "/root/ak/$1" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "${2:-lena}@127.0.0.1" id -un 2>/dev/null)" = "${2:-lena}" ]
}
can() {
  login "$@" && return
  ssh -v -n -p 2224 -i "/root/ak/$1" -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=no \
    -o UserKnownHostsFile=/dev/null "${2:-lena}@127.0.0.1" id -un 2>&1 | tail -15 >&2
  fail "$* cannot log in"
}
cannot() { ! login "$@" || fail "$* can log in"; }
put() { # CONTENT, as for printf
  rm -rf $D
  install -d -o lena -g lena -m 700 $D
  # shellcheck disable=SC2059
  printf "$1" >$F
  chown lena:lena $F
  chmod 600 $F
}

# Every type of key.
for k in one rsa ec256 ec384 ec521; do
  rm -rf $D
  twice "$K{user='lena', keys={'$(pub $k)'}, exact=true}"
  can $k
  run "1 changed" "$K{user='lena', key='$(pub $k | cut -d' ' -f1,2)', ensure='absent'}"
  cannot $k
done
twice "$K{user='lena', key='cert-authority,principals=\"lena\" $ca'}"
can cert
echo "  types ok"

# Options with quotes, spaces, commas and "#", declared, and in the file in the way.
opts='restrict,from="127.0.0.1,::1",command="id -un #a \"b, c\" d"'
put "$two\n# note\n\n  no-pty,command=\"echo \\\\\"x y\\\\\" # z\" $one other\n$one\ngarbage\n"
cat >/tmp/k1.cvl <<X
$K{user='lena', key=[==[$opts $one]==]}
X
caravel apply /tmp/k1.cvl | grep -q "1 changed" || fail "options"
caravel apply /tmp/k1.cvl | grep -q " 0 changed" || fail "options changed again"
printf '%s\n# note\n\n%s\ngarbage\n' "$two" "$opts $one" | cmp - $F || fail "the wrong lines"
can one
run "1 added, 2 removed" "$K{user='lena', keys={'$(pub rsa)', '$two'}, exact=true}" --check
run "(1 added, 3 removed)" "$K{user='lena', keys={'$(pub rsa)'}, exact=true}"
printf '# note\n\n%s\n' "$(pub rsa)" | cmp - $F || fail "exact left something"
# Windows line ends, and no line end.
put "$two\r\n$one\r\n"; run "1 changed" "$K{user='lena', key='$one', ensure='absent'}"; cannot one; can two
put "$two"; twice "$K{user='lena', key='$one'}"; can one; can two
echo "  options and lines ok"

# What is wrong is refused, without a private key on the screen or in the report.
put "$two\n"
secret=$(sed -n 3p /root/ak/one)
for bad in "$(cat /root/ak/one)" "$(head -c 60 /root/ak/one.pub)" "${one/ssh-ed25519/ssh-rsa}" "#$one" "$one
$two" "command=\"x $one" "x y $one" "" "https://example.org/k"; do
  run "failed: AuthorizedKey lena at t.cvl:1: key 1 " "$K{user='lena', key=[==[
$bad]==]}" --report /tmp/k.json --verbose
  ! grep -qF -- "$secret" /tmp/k.json || fail "a private key in the report"
  ! grep -qF -- "$secret" <<<"$out" || fail "a private key on the screen"
done
echo "$two" | cmp - $F || fail "changed by something wrong"
run "is in keys twice" "$K{user='lena', keys={'$one', 'no-pty $one'}}"
run "2 resources:" "$K{user='lena', key='$one'} $K{user='lena', key='$one', ensure='absent'}" --check
run "2 would change" "for _, u in {'lena', 'moe'} do $K{user=u, key='$one'} end" --check
echo "  mistakes ok"

# Changed by hand.
C="$K{user='lena', key='$one'}"
run "1 changed" "$C"
for change in "chmod 644 $F" "chown moe $F" "chgrp moe $F" "chmod 777 $D" "chown root $D" "sed -i /one@test/d $F" "rm $F" "rm -r $D"; do
  $change
  run "1 would change" "$C" --check
  twice "$C"
  [ "$(stat -c '%U %G %a' $D $F | tr '\n' ' ')" = "lena lena 700 lena lena 600 " ] || fail "after: $change"
  can one
done
echo "  repairs ok"

# Home folders.
useradd -M -d /home/nina nina 2>/dev/null || true
usermod -p '*' nina
run "parent directory /home/nina does not exist" "$K{user='nina', key='$one'}"
run " 0 changed" "$K{user='nina', key='$one', ensure='absent'}"
mkdir -p /srv/nina && chown nina: /srv/nina && ln -sfn /srv/nina /home/nina
twice "$K{user='nina', key='$one'}"
can one nina
for thing in "ln -s /etc/ak-none $F" "mkdir $F" "mkfifo $F"; do
  put ''; rm $F; $thing
  run "1 failed" "$C"
done
rm -rf $D; echo "  homes ok"

# While a file is replaced it is never missing, empty or anyone else's, and logins work.
put "$one\n"
echo "$K{user='lena', keys={'$one'}, exact=true}" >/tmp/k1.cvl
echo "$K{user='lena', keys={'$one', '$two'}, exact=true}" >/tmp/k2.cvl
perl -e 'my ($f, $u) = @ARGV; my $end = time + 4; while (time < $end) { for (1..200) { my @s = stat $f;
  @s && $s[7] && $s[4] == $u && ($s[2] & 07777) == 0600 or die "missing, empty, or wrong owner or mode\n" } }' $F "$(id -u lena)" & watcher=$!
while kill -0 $watcher 2>/dev/null; do
  caravel apply /tmp/k1.cvl >/dev/null; caravel apply /tmp/k2.cvl >/dev/null
  login one || fail "could not log in during a change"
done
wait $watcher || fail "seen during a change"
echo "  changes at once ok"

bugs=0
bug() { echo "FAIL: $*"; bugs=$((bugs + 1)); }
apply() { echo "$1" >/tmp/t.cvl; caravel apply /tmp/t.cvl "${@:2}" 2>&1 || true; }

# Was a bug: keys with names are taken for no keys, and exact then removes them all.
put "$one\n"
apply "$K{user='lena', keys={lena='$one'}, exact=true}" >/dev/null
login one || bug "keys = { lena = ... } with exact removed every key"

# Was a bug: a byte that is not UTF-8, in any comment, keeps a key from being removed.
put "$one Jos\xe9\n"
apply "$K{user='lena', keys={'$two'}, exact=true}" >/dev/null
! login one || bug "a comment in Latin-1 keeps exact from removing a key"

# Was a bug: forms that sshd accepts and Caravel does not know.
absent="$K{user='lena', key='$one', ensure='absent'}"
put "ssh-ed25519 ${blob:0:20}\v${blob:20}\n"; login one || echo "  this sshd refuses a control character"; apply "$absent" >/dev/null
! login one || bug "a key with a control character in it is not removed"
put "command=\"id -un #\\\\\\\\\" \",no-pty $one\n"; login one || echo "  this sshd refuses such an option"; apply "$absent" >/dev/null
! login one || bug "a key after an option with \\\\\" is not removed"

# Was a bug: one file by two paths.
rm -rf $D
two_paths="$K{user='lena', keys={'$one'}, exact=true} $K{user='lena', path='$F', key='$two'}"
apply "$two_paths" >/dev/null
apply "$two_paths" | grep -q "2 changed" && bug "exact does not see a declaration with the path of the same file"

# Was a bug: who had the file open can still write to it when it is root's.
P="path='/etc/ssh/ak/lena'"
rm -f /etc/ssh/ak/lena /tmp/ak-go
apply "$K{user='lena', $P, key='$one'}" >/dev/null
setpriv --reuid=lena --regid=lena --clear-groups sh -c "exec 3>>/etc/ssh/ak/lena; touch /tmp/ak-open; until [ -e /tmp/ak-go ]; do sleep 0.1; done; echo '$two' >&3" & writer=$!
until [ -e /tmp/ak-open ]; do sleep 0.1; done
apply "$K{user='lena', $P, key='$one', owner='root'}" >/dev/null
touch /tmp/ak-go; wait $writer; rm -f /tmp/ak-open /tmp/ak-go
rm -rf $D
! login two || bug "the user could still add a key to root's file"

# Was a bug: removing a key that is not there changes the file.
put "$two"
apply "$absent" | grep -q " 0 changed" || bug "ensure = absent changed a file without the key"

# Was a bug: a part of a key is taken for a whole one.
apply "$K{user='lena', key='ssh-rsa AAAAB3NzaC1yc2EAAAADAQAB'}" | grep -q "not a whole" || bug "accepted an RSA key that was cut off"

rm -f /etc/ssh/ak/lena
# One authority with several lines, each for other people. Its line is not that of the plain key.
rm -rf $D
A="cert-authority,principals=\"lena\" $ca" B="cert-authority,principals=\"other, x\" $ca"
apply "$K{user='lena', keys={[[$A]], [[$B]]}}" | grep -q "1 changed" || bug "two lines of one authority are not written"
[ "$(grep -c cert-authority $F)" = 2 ] || bug "an authority does not have both lines"
apply "$K{user='lena', keys={[[$A]], [[$B]]}}" | grep -q " 0 changed" || bug "two lines of one authority change again"
login cert || bug "the certificate cannot log in"
apply "$K{user='lena', key=[[$A]], ensure='absent'}" >/dev/null
[ "$(grep -c cert-authority $F)" = 1 ] || bug "removing one line of an authority did not leave the other"
! login cert || bug "the certificate can still log in"

# exact also deletes the second file that sshd of Debian reads, and only then.
put "$one\n"; echo "$two" >$D/authorized_keys2; chown lena:lena $D/authorized_keys2
apply "$K{user='lena', key='$one'}" >/dev/null; [ -e $D/authorized_keys2 ] || bug "deleted authorized_keys2 without exact"
apply "$K{user='lena', key='$one', exact=true}" --check | grep -q "would change" || bug "check does not tell of authorized_keys2"
[ -e $D/authorized_keys2 ] || bug "check deleted authorized_keys2"
apply "$K{user='lena', key='$one', exact=true}" | grep -q "1 changed" || bug "authorized_keys2 is not reported"
[ ! -e $D/authorized_keys2 ] || bug "exact left authorized_keys2"
apply "$K{user='lena', key='$one', exact=true}" | grep -q " 0 changed" || bug "authorized_keys2 is reported again"

# A directory for which sshd ignores the file: Caravel warns exactly when a login fails.
agree() { # WHAT CODE
  local warned=no works=no
  apply "$2" | grep -q "sshd does not accept" && warned=yes
  login one && works=yes
  [ $warned != $works ] || bug "$1: warned is $warned, and the login works is $works"
}
put "$one\n"; home="$K{user='lena', key='$one'}"
agree "a normal home" "$home"
chmod 775 /home/lena; agree "a home that the group can write to" "$home"
usermod -aG lena moe; agree "a home that a group with someone else can write to" "$home"; gpasswd -d moe lena >/dev/null; chmod 700 /home/lena
chown moe /home/lena; agree "a home of another user" "$home"; chown lena /home/lena
chmod 777 /home; agree "a loose directory above the home" "$home"; chmod 755 /home
rm -rf $D; other="$K{user='lena', path='/etc/ssh/ak/lena', owner='root', key='$one'}"
agree "root's directory" "$other"
chmod 777 /etc/ssh/ak; agree "a loose directory of root's" "$other"; chmod 755 /etc/ssh/ak
chown moe /etc/ssh/ak; agree "a directory of another user" "$other"; chown root /etc/ssh/ak
rm -f /etc/ssh/ak/lena
kill "$(cat /run/ak-sshd.pid)"
[ $bugs = 0 ] || fail "$bugs failures"
