#!/usr/bin/env bash
# Runs as root in the virtual machine: places where the label decides whether something works.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
says() {
  local want=$1 out
  shift
  out=$("$@" 2>&1) || true
  # What failed is in the same line as "0 changed".
  case $want in *changed*) ! grep -q "^failed: " <<<"$out" || { echo "$out"; fail "failed: $*"; } ;; esac
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $*"; }
}
run() {
  echo "$2" >/root/t.cvl
  says "$1" caravel apply /root/t.cvl
}
type() { stat -c %C "$1" | cut -d: -f3; }

# A new disk has no labels at all, and services cannot get past that.
rm -f /var/tmp/disk.img && truncate -s 40M /var/tmp/disk.img && mkfs.ext4 -q /var/tmp/disk.img
mkdir -p /var/lib/newdisk && mount -o loop /var/tmp/disk.img /var/lib/newdisk
[ "$(type /var/lib/newdisk)" = unlabeled_t ] || fail "expected a disk without labels"
umount /var/lib/newdisk
M="caravel.core.Mount{path='/var/lib/newdisk', source='/var/tmp/disk.img', type='ext4', options={'loop'}}"
run "(mounted)" "$M"
[ "$(type /var/lib/newdisk)" = var_lib_t ] || fail "the disk is $(type /var/lib/newdisk)"
run "0 changed" "$M"
run "1 changed" "caravel.core.Mount{path='/var/lib/newdisk', ensure='absent'}"
# Read-only, it has to stay as it is.
rm /var/tmp/disk.img && truncate -s 40M /var/tmp/disk.img && mkfs.ext4 -q /var/tmp/disk.img
run "(mounted)" "${M/\'loop\'/\'loop\', \'ro\'}"
run "1 changed" "caravel.core.Mount{path='/var/lib/newdisk', ensure='absent'}"
# Memory and network disks get a type with a mount option.
run "(mounted)" "caravel.core.Mount{path='/var/lib/newdisk', source='tmpfs', type='tmpfs',
  options={'context=system_u:object_r:httpd_sys_rw_content_t:s0'}}"
[ "$(type /var/lib/newdisk)" = httpd_sys_rw_content_t ] || fail "the mount option does nothing"
run "1 changed" "caravel.core.Mount{path='/var/lib/newdisk', ensure='absent'}"
rm -r /var/tmp/disk.img /var/lib/newdisk
echo "  disks ok"

# Homes outside /home need a rule, as they do without Caravel.
rm -f /root/id2 && ssh-keygen -q -t ed25519 -N '' -f /root/id2
login() {
  ssh -i /root/id2 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o BatchMode=yes \
    zoe@127.0.0.1 true 2>/dev/null
}
H="caravel.core.File{path='/data', ensure='directory'}
caravel.core.File{path='/data/home', ensure='directory'}"
Z="caravel.core.User{name='zoe', home='/data/home/zoe'}
caravel.core.AuthorizedKey{user='zoe', key='$(cut -d' ' -f1,2 /root/id2.pub)'}"
run "4 changed" "$H $Z"
login && fail "expected SELinux to refuse a key in /data/home"
E="caravel.core.Exec{
  command = 'semanage fcontext -a -e /home /data/home && restorecon -R /data/home',
  unless = 'semanage fcontext -l -C | grep -q \"^/data/home = /home\"',
}"
run "1 changed" "$H $E $Z"
run "0 changed" "$H $E $Z"
login || fail "zoe cannot log in"
[ "$(type /data/home/zoe/.ssh)" = ssh_home_t ] || fail "wrong type for .ssh"
semanage fcontext -d -e /home /data/home
# Her session takes a moment to end.
for _ in $(seq 30); do userdel -r zoe 2>/dev/null && break; sleep 1; done
! getent passwd zoe >/dev/null || fail "zoe is still there"
rm -r /data /root/id2*
echo "  homes ok"

# systemd may not start a program that is in a home folder, or was moved from one.
systemctl disable --now --quiet caravel-agent 2>/dev/null || true
rm -f /etc/caravel/config.toml /etc/systemd/system/caravel-agent.service
cp /usr/local/bin/caravel /root/caravel
says "SELinux may not let systemd start /root/caravel" /root/caravel agent install
systemctl stop caravel-agent
mv /root/caravel /usr/local/sbin/caravel
[ "$(type /usr/local/sbin/caravel)" = admin_home_t ] || fail "expected the label of a home"
says "the agent is running" /usr/local/sbin/caravel agent install
systemctl disable --now --quiet caravel-agent
rm /usr/local/sbin/caravel /etc/caravel/config.toml /etc/systemd/system/caravel-agent.service
systemctl daemon-reload
echo "  agent ok"
