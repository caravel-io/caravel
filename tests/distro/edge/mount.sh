#!/usr/bin/env bash
# Runs as root inside a privileged systemd test container: Mount, on what is found on servers.
# Some cases need e2fsprogs, dosfstools, /dev/fuse or perl, and are skipped, with a word, without them.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
fail() { echo "FAIL: $*" >&2; cat -A /etc/fstab >&2; exit 1; }
# apply MANIFEST [OPTIONS]: what it prints is in $out.
apply() {
  echo "$1" >/tmp/t.cvl
  shift
  out=$(timeout 100 caravel apply /tmp/t.cvl "$@" 2>&1) || true
}
# run WANT MANIFEST [OPTIONS]: apply it and require WANT in the output.
run() {
  local want=$1
  shift
  apply "$@"
  found "$want" || { echo "$out"; fail "expected '$want' from: $(cat /tmp/t.cvl)"; }
}
live() { findmnt -n -o "$1" --mountpoint "$2" | tail -1; }
layers() { awk -v p="$1" '$5 == p' /proc/self/mountinfo | wc -l; }
M=caravel.core.Mount
w=/srv/mount-test
loops=
# Unmount all that is on m, and begin with an fstab without lines.
reset() {
  for _ in 1 2 3 4; do umount $w/m 2>/dev/null || break; done
  echo '# c' >/etc/fstab
}
cleanup() {
  cd /
  awk -v p="$w/" 'index($5, p) == 1 {print $5}' /proc/self/mountinfo | tac | while read -r p; do
    umount "$(printf '%b' "$p")" 2>/dev/null || true
  done
  for l in $loops; do losetup -d "$l" 2>/dev/null || true; done
  rm -rf $w /usr/sbin/mount.slow
}
trap cleanup EXIT
cleanup
# If this ran here before, systemd still knows its disk, which is gone, and unmounts what comes after it.
echo '# c' >/etc/fstab
systemctl daemon-reload
mkdir -p $w/{m,real,data} && cd $w
T="$M{path='$w/m', source='want', type='tmpfs'"

# Only its own line changes, whatever else is there.
printf '\ngarbage\nonly two\n   \n\t# c\nUUID=1\t/a\text4\tdefaults\t0\t1\nwant\t%s/\ttmpfs\tnoatime\t1 2\ntmpfs %sx tmpfs defaults 0 0 # c' $w/m $w/m >/etc/fstab
chmod 640 /etc/fstab
sed "s#^want.*#want $w/m tmpfs size=1m 1 2#" /etc/fstab >/tmp/want
sed "/^want/d" /etc/fstab >/tmp/without
run "1 changed" "$T, options={'size=1m'}}"
cmp /etc/fstab /tmp/want || fail "another line changed"
[ "$(stat -c %a /etc/fstab)" = 640 ] || fail "the mode of fstab changed"
run "1 unchanged" "$T, options={'size=1m'}}"
run "1 changed" "$M{path='$w/m/', ensure='absent'}"
cmp /etc/fstab /tmp/without || fail "another line changed when removing"
rm /etc/fstab
run "1 changed" "$T}"
[ "$(cat /etc/fstab)" = "want $w/m tmpfs defaults 0 0" ] || fail "a missing fstab"
umount $w/m
printf 'a %s tmpfs noauto\nb %s/ tmpfs noauto\n' $w/m $w/m >/etc/fstab
run "has several lines" "$T}"
cp /etc/fstab /tmp/two; run "1 changed" "$M{path='$w/m', ensure='absent'}"
! grep -q "$w/m" /etc/fstab || fail "absent left a line"; cp /tmp/two /etc/fstab
echo "  fstab ok"

# Every state of the line and the mount, to every ensure. --check says the same, and changes nothing.
for line in none want old; do for mounted in none want two; do for ensure in mounted unmounted absent; do
  reset
  id="line $line, mounted $mounted, to $ensure"
  [ $line = none ] || echo "$line $w/m tmpfs defaults 0 0" >>/etc/fstab
  [ $mounted != two ] || mount -t tmpfs under $w/m
  [ $mounted = none ] || mount -t tmpfs want $w/m
  want="want $w/m tmpfs defaults 0 0"
  d="$T, ensure='$ensure'}"
  [ $ensure != unmounted ] || { want="want $w/m tmpfs noauto 0 0"; d="$T, options={'noauto'}, ensure='unmounted'}"; }
  [ $ensure != absent ] || { want=; d="$M{path='$w/m', ensure='absent'}"; }
  cp /etc/fstab /tmp/before
  n=$(layers $w/m)
  apply "$d" --check
  would=$(grep -c "^would change" <<<"$out" || true)
  cmp -s /etc/fstab /tmp/before && [ "$n" = "$(layers $w/m)" ] || fail "--check changed something: $id"
  apply "$d"
  [ "$(grep -c "^changed" <<<"$out" || true)" = "$would" ] || fail "--check differs: $id: $out"
  run "1 unchanged" "$d"
  case $ensure in
    mounted) [ "$(live SOURCE $w/m)" = want ] ;;
    *) [ "$(layers $w/m)" = 0 ] ;;
  esac || fail "wrong mount: $id"
  [ "$(grep " $w/m " /etc/fstab || true)" = "$want" ] || fail "wrong line: $id"
done; done; done
echo "  states ok"

# Odd names are not options, and nothing goes through a shell.
reset
odd="$w/-o \$(touch $w/no) \"q\" #ü\\040"
mkdir -p "$odd"
for want in "1 changed" "1 unchanged"; do
  run "$want" "$M{path=[[$odd]], source='-o bind #x', type='tmpfs', options={'size=1m'}}"
done
run "1 changed" "$M{path=[[$odd]], ensure='absent'}"
[ "$(cat /etc/fstab)" = '# c' ] && [ ! -e $w/no ] || fail "odd names"
run "1 failed" "$M{path='$w/m', source='s:/x', type='nosuchfs'}"
[ "$(cat /etc/fstab)" = '# c' ] || fail "a line of a type that does not exist"
run "does not exist" "$M{path='$w/none', source='x', type='tmpfs'}"
mount -t tmpfs a $w/m && mkdir $w/m/in && mount -t tmpfs b $w/m/in
run "busy" "$M{path='$w/m', ensure='absent'}"
umount $w/m/in $w/m
# A run that ends during the mount leaves the line out.
printf '#!/bin/sh\nsleep 2\nexec mount -i -t tmpfs "$1" "$2"\n' >/usr/sbin/mount.slow
chmod +x /usr/sbin/mount.slow
echo "$M{path='$w/m', source='x', type='slow'}" >/tmp/t.cvl
caravel apply /tmp/t.cvl >/dev/null 2>&1 &
p=$!
sleep 0.5
kill -9 $p
wait $p 2>/dev/null || true
[ "$(cat /etc/fstab)" = '# c' ] || fail "a line for a mount that did not finish"
sleep 2
echo "  names and failures ok"

known=0
bug() { known=$((known + 1)); echo "FAIL: $1"; }

# Was a bug: a remount accepts options that a mount refuses, so the next boot stops.
[ -e /dev/loop-control ] || mknod /dev/loop-control c 10 237
for i in $(seq 0 31); do [ -e /dev/loop$i ] || mknod /dev/loop$i b 7 $i; done
l=
run " unchanged" "for _, p in ipairs{'dosfstools', 'e2fsprogs'} do caravel.core.Package{name=p} end print(' unchanged')"
for t in vfat:umask=9 vfat:nonsense ext4:nonsense; do
  kind=${t%%:*} option=${t#*:}
  command -v mkfs.$kind >/dev/null || { echo "  skipped 1 for $kind"; continue; }
  reset
  rm -f $w/img
  truncate -s 20M $w/img
  mkfs.$kind $w/img >/dev/null 2>&1
  l=$(losetup -f --show $w/img)
  loops="$loops $l"
  echo "$l $w/m $kind defaults 0 0" >/etc/fstab
  mount $w/m
  apply "$M{path='$w/m', source='$l', type='$kind', options={'$option'}}"
  umount $w/m
  if grep -q "$option" /etc/fstab && ! mount $w/m 2>/dev/null; then
    bug "1: wrote the option $option of $kind, with which it does not mount"
  fi
done

# Was a bug: the type of what somebody mounted by hand is not compared, so the next boot stops.
if command -v mkfs.ext4 >/dev/null; then
  reset
  mount $l $w/m
  apply "$M{path='$w/m', source='$l', type='xfs'}"
  ! grep -q xfs /etc/fstab || bug "2: wrote type xfs for an ext4 that was mounted by hand"
fi

# Was a bug: a relative source is taken from the working directory, which is another one at boot.
reset
apply "$M{path='$w/m', source='data', type='none', options={'bind'}}"
! grep -q '^data ' /etc/fstab || bug "3: wrote a relative source"

# Was a bug: a line added during the mount is lost.
reset
(sleep 1; echo 'UUID=7 /important ext4 defaults 0 2' >>/etc/fstab) &
apply "$M{path='$w/m', source='x', type='slow'}"
wait $!
grep -q important /etc/fstab || bug "4: lost a line that somebody added meanwhile"

# Was a bug: a no-break space splits a field, though only a space and a tab do for the system.
reset
printf '//nas/x\xc2\xa0%s/m /mnt cifs noauto 0 0\n' $w >>/etc/fstab
apply "$M{path='$w/m', ensure='absent'}"
grep -q nas /etc/fstab || bug "5: removed the line of another mount"
reset
p=$(printf '%s/a\xc2\xa0b' $w)
mkdir -p "$p"
for _ in 1 2; do apply "$M{path='$p', source='x', type='tmpfs'}"; done
[ "$(grep -c "^x" /etc/fstab)" = 1 ] || bug "5: adds its line again in each run"
umount "$p"

# Was a bug: a user swaps the directory for a link between the check and the mount. A race: it can miss.
if command -v perl >/dev/null; then
  id mountuser >/dev/null 2>&1 || useradd mountuser
  mkdir -p $w/home/d $w/victim
  ln -sfn $w/victim $w/home/ln
  chown -h mountuser $w/home $w/home/d $w/home/ln
  cat >/tmp/swap.pl <<'X'
my ($uid, $nr, $a, $b) = @ARGV; $) = "$uid $uid"; $> = $uid; $nr += 0;
my $end = time + 60; while (time < $end) { syscall($nr, -100, $a, -100, $b, 2) }
X
  nr=276; [ "$(uname -m)" = aarch64 ] || nr=316
  perl /tmp/swap.pl "$(id -u mountuser)" $nr $w/home/d $w/home/ln &
  p=$!
  for _ in $(seq 100); do
    echo '# c' >/etc/fstab
    apply "$M{path='$w/home/d', source='x', type='tmpfs'}"
    [ "$(layers $w/victim)" = 0 ] || { bug "6: mounted on what a link of a user leads to"; break; }
    umount $w/home/d 2>/dev/null || umount $w/home/ln 2>/dev/null || true
  done
  kill $p
  wait $p 2>/dev/null || true
fi

# Was a bug: something else is mounted than the line says, and nobody hears of it.
reset
echo "want $w/m tmpfs defaults 0 0" >>/etc/fstab
mount -t ramfs stranger $w/m
apply "$T}"
[ "$(live SOURCE $w/m)" = want ] || grep -q ^failed <<<"$out" || bug "8: 'unchanged' with something else mounted"

# Was a bug: options that are taken away stay.
reset
apply "$T, options={'noatime', 'nosuid', 'noexec'}}"
run "1 changed" "$T, options={'nosuid'}}"; [ "$(live SOURCE $w/m)" = want ] || bug "9: not mounted"
! live OPTIONS $w/m | grep -qE 'noatime|noexec' || bug "9: options that were taken away stay on a tmpfs"
reset
B="$M{path='$w/m', source='$w/real', type='none', options="
apply "$B{'bind', 'ro'}}"
run "1 changed" "$B{'bind'}}"; [ "$(layers $w/m)" = 1 ] || bug "9: the bind mount is not there"
! live OPTIONS $w/m | tr , '\n' | grep -qx ro || bug "9: a bind mount stays read-only"

# Was a bug: after a run that ended between the mount and the line, or a bind mount by hand.
reset
mount --bind $w/real $w/m
apply "$B{'bind'}}"
grep -q "1 changed" <<<"$out" && ! grep -q "something other" <<<"$out" || bug "10: does not know its own bind mount without a line"

# Was a bug: a file system whose server or program is gone cannot be unmounted.
reset
if exec 5<>/dev/fuse && mount -i -t fuse -o fd=5,rootmode=40000,user_id=0,group_id=0 dead $w/m; then
  exec 5>&-
  apply "$M{path='$w/m', ensure='absent'}"
  [ "$(layers $w/m)" = 0 ] || bug "11: cannot unmount a dead file system"
else
  echo "  skipped 11"
fi

# Was a bug: a line that reaches the same directory through a link is not seen.
reset
ln -sfn $w/m $w/link
echo "want $w/link tmpfs size=1m 0 0" >>/etc/fstab
apply "$M{path='$w/m', ensure='absent'}"
! grep -q link /etc/fstab || bug "12: 'absent', but it is mounted again at boot"

# Was a bug: the password in a line that is replaced is in the report, though not everybody can read fstab.
reset
echo "x $w/m tmpfs noauto,password=hunter2 0 0" >/etc/fstab
chmod 600 /etc/fstab
apply "$M{path='$w/m', source='x', type='tmpfs', options={'noauto'}, ensure='unmounted'}" --report /tmp/r.json
chmod 644 /etc/fstab
! grep -q hunter2 /tmp/r.json || bug "13: the report has a password from a private fstab"

# Was a bug: a mount that fails showed its whole command, with the password.
mkdir -p $w/m
for what in "type='cifs', options={'noauto', 'username=x', 'password=TOPSECRET'}" "type='ceph', options={'noauto', 'secret=TOPSECRET'}"; do
  reset
  run "failed: Mount" "$M{path='$w/m', source='//127.0.0.1/x', $what}" --report /tmp/r.json
  grep -q 'o noauto.*=(sensitive) -- //127.0.0.1/x' /tmp/r.json || { cat /tmp/r.json; bug "the error does not say what was tried"; }
  ! grep -q TOPSECRET /tmp/r.json || bug "the report has the password of a mount that failed"
  ! grep -q TOPSECRET <<<"$out" || bug "the output has the password of a mount that failed"
done

# Was a bug: a newline in a field that is kept is written as a real one.
printf 'a %s/m tmpfs noauto,x-c=1\\0122 0 0\n' $w >/etc/fstab
apply "$M{path='$w/m', source='b', type='tmpfs', ensure='unmounted'}"
[ "$(wc -l </etc/fstab)" = 1 ] || bug "14: broke its line in two"

# Only listed: a line that nothing has tried must not be able to stop the boot.
reset
for options in "" ", options={'noatime'}"; do run "needs the option noauto or nofail" "$T, ensure='unmounted'$options}"; done
[ "$(cat /etc/fstab)" = '# c' ] || bug "wrote a line that it refused"
echo "want $w/m tmpfs nofail 0 0" >>/etc/fstab; run "1 unchanged" "$T, ensure='unmounted'}"

if command -v mkfs.ext4 >/dev/null; then
  reset; umount "$w/m" 2>/dev/null || true
  truncate -s 20M $w/img2; mkfs.ext4 -q $w/img2; d=$(losetup -f --show $w/img2); loops="$loops $d"
  # The same disk under another name: only the line changes, also while a program has a file open there.
  id=$(blkid -s UUID -o value $d); mkdir -p /dev/disk/by-uuid; ln -sfn $d /dev/disk/by-uuid/$id
  echo "$d $w/m ext4 defaults 0 0" >>/etc/fstab; mount $w/m
  sleep 100 >$w/m/open & holder=$!
  run "1 changed" "$M{path='$w/m', source='UUID=$id', type='ext4'}"
  grep -q "^UUID=$id $w/m " /etc/fstab || bug "did not change the name of the disk"
  kill -0 $holder && [ "$(layers $w/m)" = 1 ] || bug "mounted it again"
  run "1 unchanged" "$M{path='$w/m', source='UUID=$id', type='ext4'}"
  # After an error, ext4 can turn read-only. The file stays open meanwhile, as systemd 239 unmounts a disk of which udev says
  # nothing, and a container has no udev. How that goes in a real machine is tested in `tests/vm/disks.sh`.
  ! grep -q "is read-only, although" <<<"$out" || bug "warned of a disk that is fine"
  error=/sys/fs/ext4/${d#/dev/}/trigger_fs_error
  if mount -o remount,errors=remount-ro $w/m && echo test 2>/dev/null >$error; then
    apply "$M{path='$w/m', source='UUID=$id', type='ext4'}"
    grep -q "is read-only, although" <<<"$out" || { bug "no warning of a disk that turned read-only"; grep " $w/m " /proc/self/mountinfo; }
  else echo "  skipped: cannot make ext4 fail"; fi
  kill $holder; wait $holder 2>/dev/null || true
  umount $w/m 2>/dev/null || true; mount -o ro $d $w/m; sed -i "s/defaults/ro/" /etc/fstab
  apply "$M{path='$w/m', source='UUID=$id', type='ext4'}"; ! grep -q "although" <<<"$out" || bug "warned of a disk that is read-only on purpose"
  umount $w/m 2>/dev/null || true; rm -f /dev/disk/by-uuid/$id

  # Was a bug: systemd mounted the disk in the same moment, and that it was mounted already counted as a failure. This does the
  # same: it mounts the disk, with other options, and then fails as `mount` does. A program has its current directory there meanwhile, as
  # systemd 239 unmounts the disk otherwise, as above.
  reset
  cat >/sbin/mount.ext4 <<'EOF'
#!/bin/sh
case "$*" in
  *remount*) exec mount -i -t ext4 "$@" ;;
  *) [ -e /tmp/nothing ] || { mount -i -t ext4 "$1" "$2"; cd "$2"; sleep 100 >/dev/null 2>&1 </dev/null & echo $! >/tmp/holder; }; echo "mount: $2: $1 already mounted on $2." >&2; exit 32 ;;
esac
EOF
  chmod 755 /sbin/mount.ext4
  touch /tmp/nothing
  run "already mounted on" "$M{path='$w/m', source='$d', type='ext4', options={'noatime'}}"
  ! mountpoint -q $w/m && ! grep -q " $w/m " /etc/fstab || bug "a mount that failed left something"
  rm /tmp/nothing
  run "1 changed" "$M{path='$w/m', source='$d', type='ext4', options={'noatime'}}"
  [ "$(layers $w/m)" = 1 ] && findmnt -n -o OPTIONS $w/m | grep -q noatime || bug "not mounted with its options"
  grep -q "^$d $w/m ext4 noatime " /etc/fstab || bug "did not write the line"
  rm /sbin/mount.ext4
  run "1 unchanged" "$M{path='$w/m', source='$d', type='ext4', options={'noatime'}}"
  kill "$(cat /tmp/holder)"; rm /tmp/holder
  umount $w/m 2>/dev/null || true
fi

reset
[ $known = 0 ] || fail "$known failures"
