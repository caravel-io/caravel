#!/usr/bin/env bash
# Runs as root in the machine: Mount with real block devices, udev and systemd, which a container has not.
set -euo pipefail
fail() { echo "FAIL: $*" >&2; journalctl --no-pager -n 10 >&2; exit 1; }
w=/srv/disk
mkdir -p $w
line() { grep " $w " /etc/fstab || true; }
put() { sed -i "\\# $w #d" /etc/fstab; echo "$1" >>/etc/fstab; systemctl daemon-reload; }
apply() { echo "caravel.core.Mount{path='$w', type='xfs', options={'nofail'}, source='$1'}" >/root/t.cvl; out=$(caravel apply /root/t.cvl 2>&1) || true; }

# Was a bug: with a disk in fstab that is gone, systemd of RHEL 8 unmounts its replacement two seconds after the run.
for i in 1 2 3; do
  truncate -s 300M /root/disk$i; mkfs.xfs -q /root/disk$i; d=$(losetup -f --show /root/disk$i); udevadm settle
  id=$(blkid -s UUID -o value "$d"); old="UUID=aaaaaaaa-0000-4000-8000-00000000000$i $w xfs nofail 0 0"
  put "$old"
  # One that cannot be mounted changes nothing.
  apply "UUID=bbbbbbbb-0000-4000-8000-00000000000$i"
  grep -q "^failed: " <<<"$out" && [ "$(line)" = "$old" ] || fail "a failure left $(line): $out"
  apply "UUID=$id"
  grep -q "1 changed" <<<"$out" || fail "$out"
  sleep 3
  mountpoint -q $w || fail "systemd unmounted it"
  [ "$(line)" = "UUID=$id $w xfs nofail 0 0" ] || fail "wrote $(line)"
  apply "UUID=$id"
  grep -q "1 unchanged" <<<"$out" || fail "$out"
  if [ $i != 3 ]; then umount $w; continue; fi
  # From this disk to the next, while it is mounted.
  truncate -s 300M /root/disk4; mkfs.xfs -q /root/disk4; e=$(losetup -f --show /root/disk4); udevadm settle
  apply "UUID=$(blkid -s UUID -o value "$e")"
  sleep 3
  [ "$(findmnt -n -o SOURCE $w)" = "$e" ] || fail "did not change the disk: $out"
done
umount $w
losetup -D
rm -f /root/disk?
sed -i "\\# $w #d" /etc/fstab
systemctl daemon-reload
echo "  disks ok"
