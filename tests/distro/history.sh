#!/usr/bin/env bash
# Runs as root inside a test container: keeping old versions of files, and putting them back.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
state=/tmp/history-state
config=/tmp/history.toml
printf 'state_dir = "%s"\n[history]\nsize = "1MB"\n' $state >$config
caravel() { command caravel --config $config "$@"; }
apply() { # WANT CODE
  local out
  echo "$2" >/tmp/h.cvl
  out=$(caravel apply /tmp/h.cvl 2>&1) || true
  grep -qF -- "$1" <<<"$out" || { echo "$out"; fail "expected '$1' from: $2"; }
}
hash_of() { sha256sum "$1" | cut -c1-64; }
F=caravel.core.File

# The owner, group and mode come back, also those that a new owner loses.
useradd -m hanna
mkdir /srv/history
echo old >/srv/history/tool
chown hanna:daemon /srv/history/tool
chmod 6775 /srv/history/tool
old=$(hash_of /srv/history/tool)
apply "1 changed" "$F{path='/srv/history/tool', content='new', owner='root', group='root'}"
[ "$(stat -c '%U %G %a' /srv/history/tool)" = "root root 755" ] || fail "wrong start"
says "hanna daemon" caravel history /srv/history
says "restored: /srv/history/tool" caravel history restore "$old"
[ "$(stat -c '%U %G %a' /srv/history/tool)" = "hanna daemon 6775" ] || fail "restored something else"
echo "  owner, group and mode ok"

# Other users can neither read nor list what is kept.
as_hanna() { setpriv --reuid=hanna --regid=hanna --clear-groups env HOME=/home/hanna sh -c "$1"; }
as_hanna "ls $state/state/history || cat $state/state/history/$old" 2>/dev/null && fail "another user can read it"
[ "$(find $state/state/history -perm /077)" = "" ] || fail "others have rights"
says "use sudo" as_hanna "/usr/local/bin/caravel history /srv/history/tool"
echo "  only for root ok"

# Resources that write files of their own.
echo '# not empty' >>/etc/fstab # Rocky 10 has none in a container.
cp /etc/fstab /tmp/fstab.before
install -d -m 0700 -o hanna -g hanna /home/hanna/.ssh
echo "# by hand" >/home/hanna/.ssh/authorized_keys
chown hanna:hanna /home/hanna/.ssh/authorized_keys
key="ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB test"
apply "1 changed" "caravel.core.AuthorizedKey{user='hanna', key='$key', exact=true}"
says "authorized_keys" caravel history /home/hanna
apply "changed" "caravel.core.Sysctl{name='net.ipv4.tcp_keepalive_intvl', value='70'}"
apply "1 changed" "caravel.core.Sysctl{name='net.ipv4.tcp_keepalive_intvl', ensure='absent'}"
says "(deleted at h.cvl:1)" caravel history /etc/sysctl.d
echo "  other resources ok"

# Hanna swaps a folder for a link: neither keeping nor restoring follows it.
as_hanna 'mkdir /home/hanna/app && echo mine >/home/hanna/app/conf'
mine=$(hash_of /home/hanna/app/conf)
apply "1 changed" "$F{path='/home/hanna/app/conf', content='new'}"
mkdir /etc/history-victim
echo keep >/etc/history-victim/conf
as_hanna 'mv /home/hanna/app /home/hanna/moved && ln -s /etc/history-victim /home/hanna/app'
says "another user could have made" caravel history restore "$mine"
[ "$(cat /etc/history-victim/conf)" = keep ] || fail "restored through a link"
as_hanna 'rm /home/hanna/app && mkdir /home/hanna/app && ln -s /etc/history-victim/conf /home/hanna/app/conf'
says "is not a file any more" caravel history restore "$mine"
[ "$(cat /etc/history-victim/conf)" = keep ] || fail "restored through a link"
as_hanna 'rm -r /home/hanna/app'
says "is gone; make it first" caravel history restore "$mine"
echo "  a user's links are not followed ok"

# A folder that hanna fills does not push out what was root's.
echo precious >/srv/history/conf
precious=$(hash_of /srv/history/conf)
apply "1 changed" "$F{path='/srv/history/conf', content='x'}"
mkdir -p /srv/history-empty
as_hanna 'mkdir /home/hanna/full; for i in $(seq 400); do head -c 5000 /dev/urandom >/home/hanna/full/$i; done'
purge="$F{path='/home/hanna/full', ensure='directory', source='/srv/history-empty', purge=true}
$F{path='/srv/history/after', content='x'}"
echo after >/srv/history/after
after=$(hash_of /srv/history/after)
apply "replaces or deletes more than the \`size\`" "$purge"
[ -z "$(ls /home/hanna/full)" ] || fail "did not purge"
[ -e $state/state/history/"$precious" ] || fail "a user pushed out the history"
[ -e $state/state/history/"$after" ] || fail "a user stopped the history"
[ "$(du -sk $state/state/history | cut -f1)" -lt 3000 ] || fail "the history is too large"
echo "  a user cannot push out the rest ok"

# A full disk is a warning, and the run goes on.
state=/tmp/history-small
mkdir $state
mount -t tmpfs -o size=256k tmpfs $state
printf 'state_dir = "%s"\n' $state >$config
head -c 200000 /dev/urandom >/srv/history/big1
head -c 200000 /dev/urandom >/srv/history/big2
big1=$(hash_of /srv/history/big1)
apply "this run keeps no old versions" "
$F{path='/srv/history/big1', content='x'}
$F{path='/srv/history/big2', content='x'}"
[ "$(cat /srv/history/big1 /srv/history/big2)" = xx ] || fail "a full disk stopped the run"
says "restored" caravel history restore "$big1"
[ "$(hash_of /srv/history/big1)" = "$big1" ] || fail "restored something else"
# How many fit depends on the page size of the kernel. Those that are there must be whole.
for file in $(ls -A $state/state/history); do
  [ "$file" = index.jsonl ] || [ "$(hash_of "$state/state/history/$file")" = "$file" ] || fail "left a half-written file, $file"
done
umount $state
echo "  a full disk ok"
