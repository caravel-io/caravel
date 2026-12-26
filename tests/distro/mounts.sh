#!/usr/bin/env bash
# Runs as root inside a systemd test container: Mount.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; cat /etc/fstab >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
live() { findmnt -n -o OPTIONS --mountpoint "$1"; }
M=caravel.core.Mount
F="caravel.core.File{path='/srv/a b', ensure='directory'}"
echo '# A comment, and no newline at the end' >/etc/fstab
printf 'UUID=0 /elsewhere ext4 noauto 0 0' >>/etc/fstab
cp /etc/fstab /tmp/fstab.before
T="$M{path='/srv/a b', source='tmpfs', type='tmpfs'"

run "declare a File first" "$T}"
run "2 would change" "$F $T}" --check
cmp /etc/fstab /tmp/fstab.before || fail "check mode changed fstab"
run "2 changed" "$F $T}"
run "2 unchanged, 0 changed" "$F $T}"
# The live options are longer, and are left alone.
[ "$(live '/srv/a b')" != defaults ] || fail "expected longer live options"
grep -qxF 'tmpfs /srv/a\040b tmpfs defaults 0 0' /etc/fstab || fail "wrong line"
grep -q '^UUID=0 /elsewhere ext4 noauto 0 0$' /etc/fstab || fail "another line changed"
# systemd has read it.
systemctl show -p FragmentPath "$(systemd-escape --path --suffix=mount '/srv/a b')" | grep -q generator ||
  fail "systemd was not reloaded"

touch '/srv/a b/kept'
run "(options)" "$T, options={'noatime', 'nofail'}}"
live '/srv/a b' | grep -q noatime || fail "not remounted"
[ -e '/srv/a b/kept' ] || fail "new options unmounted it"
run "0 changed" "$T}"
run "remounting with the new options" "$T, options={'size=nonsense'}}"
grep -q nonsense /etc/fstab && fail "wrote options that do not work"
echo "  mounting and options ok"

umount '/srv/a b'
run "changed: Mount /srv/a b (mounted)" "$T}"
run "1 changed" "$T, ensure='unmounted'}"
findmnt '/srv/a b' >/dev/null && fail "still mounted"
run "0 changed" "$T, ensure='unmounted'}"
run "1 changed" "$T}"

# A real filesystem in place of the other, once nothing uses that.
if ! command -v mkfs.ext4 >/dev/null; then
  run "changed" "caravel.core.Package{name='e2fsprogs', refresh=true}"
fi
# A container has no loop devices of its own.
for i in $(seq 0 31); do [ -e /dev/loop$i ] || mknod /dev/loop$i b 7 $i; done
truncate -s 16M /tmp/disk.img
mkfs.ext4 -q -F /tmp/disk.img
D="$M{path='/srv/a b', source='/tmp/disk.img', type='ext4', options={'loop', 'noatime'}, pass=2}"
(cd '/srv/a b' && exec sleep 300) &
user=$!
sleep 0.5
run "busy" "$D"
grep -q disk.img /etc/fstab && fail "changed fstab though it was busy"
kill $user
wait $user 2>/dev/null || true
# What was there comes back if the new one does not mount.
run "failed: " "$M{path='/srv/a b', source='/tmp/missing.img', type='ext4', options={'loop'}}"
[ "$(findmnt -n -o FSTYPE --mountpoint '/srv/a b')" = tmpfs ] || fail "the old one was not put back"
grep -q missing /etc/fstab && fail "wrote a source that does not work"
run "(source, type, options, pass)" "$D"
sleep 1
[ "$(findmnt -n -o FSTYPE --mountpoint '/srv/a b')" = ext4 ] || fail "not the new filesystem"
grep -qxF '/tmp/disk.img /srv/a\040b ext4 loop,noatime 0 2' /etc/fstab || fail "wrong line"
run "0 changed" "$D"
run "nothing is mounted" "$M{path='/mnt', source='UUID=1234', type='ext4', options={'nofail'}}"
echo "  changing the source ok"

# Mounted by hand.
mkdir -p /srv/hand /srv/link-target
mount -t tmpfs byhand /srv/hand
run "something other than" "$M{path='/srv/hand', source='tmpfs', type='tmpfs'}"
run "(mounted, but not in /etc/fstab -> mounted, source, type, options, pass)" "$M{path='/srv/hand', source='byhand', type='tmpfs'}"
ln -sfn /srv/link-target /srv/link
run "is a link" "$M{path='/srv/link', source='tmpfs', type='tmpfs'}"
# A bind mount, read-only.
run "1 changed" "$M{path='/srv/link-target', source='/etc', type='none', options={'bind'}}"
run "1 changed" "$M{path='/srv/link-target', source='/etc', type='none', options={'bind', 'ro'}}"
live /srv/link-target | grep -qw ro || fail "the bind mount is not read-only"
echo "  existing and bind mounts ok"

for path in '/srv/a b' /srv/hand /srv/link-target; do
  run "1 changed" "$M{path='$path', ensure='absent'}"
  run "0 changed" "$M{path='$path', ensure='absent'}"
  findmnt "$path" >/dev/null && fail "$path is still mounted"
done
[ "$(cat /etc/fstab)" = "$(cat /tmp/fstab.before)" ] || fail "fstab is not as before"
rm -rf /srv/link /srv/hand /srv/link-target '/srv/a b' /tmp/disk.img
echo "  removing ok"
