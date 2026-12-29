#!/usr/bin/env bash
# Runs as root inside a systemd test container: Sysctl beyond tests/distro/sysctls.sh. Only touches settings that each container has
# for itself. The files of the system are moved away first, as systemd-sysctl and `sysctl --system` would apply its global settings.
# RHEL 9 and 10 have no systemd-sysctl in the container; there only `sysctl --system` is tried.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
is() { [ "$(tr '\t' ' ' <"$1")" = "$2" ] || fail "$1 is $(cat "$1"), not $2${3:+: $3}"; }
R=caravel.core.Sysctl
v4=/proc/sys/net/ipv4 d=/etc/sysctl.d
live=$v4/tcp_keepalive_time file=$d/zzz-caravel-1-net.ipv4.tcp_keepalive_time.conf
T="$R{name='net.ipv4.tcp_keepalive_time'"

saved=$(mktemp -d)
folders="$d /run/sysctl.d /usr/local/lib/sysctl.d /usr/lib/sysctl.d"
for x in $folders; do mkdir -p "$x" "$saved$x"; find "$x" -mindepth 1 -maxdepth 1 -exec mv -t "$saved$x" {} +; done
[ ! -e /etc/sysctl.conf ] || mv /etc/sysctl.conf "$saved/"
clean() { for x in $folders; do find "$x" -mindepth 1 -delete; done; rm -f /etc/sysctl.conf; }
reset() { echo 0 >$v4/ip_forward; echo 0 >$v4/conf/eth0/forwarding; echo 0 >$v4/conf/all/accept_redirects; echo 100 >$live; }
finish() {
  clean; reset; echo 7200 >$live
  for x in $folders; do find "$saved$x" -mindepth 1 -maxdepth 1 -exec mv -t "$x" {} +; done
  [ ! -e "$saved/sysctl.conf" ] || mv "$saved/sysctl.conf" /etc/
}
trap finish EXIT
system() { reset; sysctl --system >/dev/null 2>&1 || true; }
boot() { reset; if [ -x /usr/lib/systemd/systemd-sysctl ]; then /usr/lib/systemd/systemd-sysctl; else sysctl --system >/dev/null 2>&1; fi; }

# What else sets it, and still leaves the last word to Caravel after a restart.
for other in $d/99-x.conf $d/custom.conf /run/sysctl.d/99-x.conf /usr/lib/sysctl.d/50-x.conf \
  /usr/lib/sysctl.d/net.ipv4.tcp_keepalive_time.conf; do
  clean; reset
  echo 'net.ipv4.tcp_keepalive_time = 111' >$other
  run "1 changed" "$T, value=222}"
  boot; is $live 222 "after a restart, with $other"
  system; is $live 222 "after sysctl --system, with $other"
done
clean; echo 'net.ipv4.tcp_keepalive_time = 111' >/etc/sysctl.conf; ln -s ../sysctl.conf $d/99-sysctl.conf
run "1 changed" "$T, value=222}"
[ ! -x /usr/lib/systemd/systemd-sysctl ] || { boot; is $live 222 "after a restart, with /etc/sysctl.conf"; }
clean; echo 'net.ipv4.conf.*.rp_filter = 2' >$d/zz.conf
run "1 changed" "$R{name='net.ipv4.conf.eth0.rp_filter', value=1}"
echo 0 >$v4/conf/eth0/rp_filter; boot; is $v4/conf/eth0/rp_filter 1 "a wildcard elsewhere"
clean
run "2 changed" "$R{name='net.ipv4.conf.all.forwarding', value=1} $R{name='net.ipv4.conf.eth0.forwarding', value=0}"
boot; is $v4/conf/eth0/forwarding 0 "after all.forwarding"
echo "  other files and a restart ok"

# From each state to the declared one, and only what is wrong changes.
clean; reset
run "(value 100 -> 222; $file created)" "$T, value=222}"
echo 5 >$live; run "(value 5 -> 222)" "$T, value=222}"
sed -i 's/222/333/' $file; run "($file content)" "$T, value=222}"
chmod 600 $file; run "0 changed" "$T, value=222}"; run "mode 0600 -> 0644" "$T, value=222, mode='0644'}"
rm $file; ln -s /dev/null $file; run "is a symlink" "$T, value=222}"; rm $file
for v in 1.5 -1e30 0/0 18446744073692774399; do run "not a whole number" "$T, value=$v}"; is $live 222; done
for v in "'1.5'" "'\$(id)'"; do run "did not accept" "$T, value=$v}"; is $live 222; done
for n in net/../../../etc/x net.//..x /net/x net.ipv4.conf.*.forwarding 'net.ipv4.ip_forward '; do
  run "name must be that of one setting" "$R{name='$n', value=1}"
done
run "1 changed" "$R{name='net.ipv4.tcp_rmem', value='4096\t87380  6291456'}"
is $v4/tcp_rmem "4096 87380 6291456"
run "0 changed" "$R{name='net.ipv4.tcp_rmem', value='4096 87380 6291456'}"
run "1 changed" "$R{name='kernel.shmmax', value='18446744073692774399'}"
is /proc/sys/kernel/shmmax 18446744073692774399
echo "  states and values ok"

bugs=0
bug() { bugs=$((bugs + 1)); echo "FAIL: $*"; }

# Was a bug: at a restart, ip_forward comes last and sets the forwarding of every interface.
clean; reset
run "2 changed" "$R{name='net.ipv4.ip_forward', value=1} $R{name='net.ipv4.conf.eth0.forwarding', value=0}"
is $v4/conf/eth0/forwarding 0
boot; [ "$(cat $v4/conf/eth0/forwarding)" = 0 ] || bug "a restart turns forwarding of eth0 on"

# Was a bug: a refused value stays in the kernel. Every kernel turns this one into 200.
clean; reset
run failed "$T, value='0xc8'}"
[ "$(cat $live)" = 100 ] || bug "a run that failed left $(cat $live) in the kernel"

# Was a bug: files that sort after ours win at every restart, without a word.
clean; echo 'net.ipv4.tcp_keepalive_time = 111' >$d/zz-x.conf
run "changed" "$T, value=222}"
boot; [ "$(cat $live)" = 222 ] || bug "zz-x.conf wins after a restart"

# Was a bug: a file that somebody else made is deleted.
clean; echo 'net.ipv4.tcp_keepalive_time = 111' >$file
echo "$T, ensure='absent'}" >/tmp/t.cvl; caravel apply /tmp/t.cvl >/dev/null 2>&1 || true
[ -e $file ] || bug "absent deleted a file that is not from Caravel"

# Was a bug: eth9.100 and eth9-100 share a file.
clean
printf '# Managed by Caravel.\nnet.ipv4.conf.eth9-100.forwarding = 1\n' >$d/zzz-caravel-1-net.ipv4.conf.eth9-100.forwarding.conf
echo "$R{name='net/ipv4/conf/eth9.100/forwarding', ensure='absent'}" >/tmp/t.cvl
caravel apply /tmp/t.cvl >/dev/null
[ -e $d/zzz-caravel-1-net.ipv4.conf.eth9-100.forwarding.conf ] || bug "eth9.100 deleted the file of eth9-100"

# Was a bug: settings that cannot be read until they are set.
clean
echo "$R{name='net.ipv6.conf.eth0.stable_secret', value='2001:0db8:0000:0000:0000:0000:0000:0001'}" >/tmp/t.cvl
caravel apply /tmp/t.cvl >/dev/null 2>&1 || bug "stable_secret cannot be set"

# Was a bug: a list cannot be emptied.
echo "$R{name='net.ipv4.ip_local_reserved_ports', value=''}" >/tmp/t.cvl
reserved=$v4/ip_local_reserved_ports; echo 8080,9090 >$reserved
caravel apply /tmp/t.cvl >/dev/null 2>&1 || bug "an empty value is refused"
[ -z "$(cat $reserved)" ] || bug "not emptied"
echo 8080 >$reserved; boot; [ -z "$(cat $reserved)" ] || bug "not empty after a restart"
echo >$reserved

# Was a bug: the old value of a secret setting is shown when it changes.
clean; h=$(hostname -s); rm -rf /tmp/secret; mkdir -p /tmp/secret/data
(
  cd /tmp/secret; touch Caravel.toml; exec </dev/null >/dev/null 2>&1
  caravel secrets init --name root; key=$(caravel secrets key create --host 2>&1 | grep -oE 'age1[a-z0-9]+' | head -1)
  printf '\n[secrets.hosts]\n%s = "%s"\n' "$h" "${key:-$(grep -oE 'age1[a-z0-9]+' Caravel.toml)}" >>Caravel.toml
  echo "$R{name='kernel.domainname', mode='0600', value=require('data/$h').s}" >init.cvl
  for v in FIRSTVALUE SECONDVALUE; do
    echo "return { s = caravel.encrypt('$v') }" >data/$h.cvl; caravel secrets encrypt --yes data/$h.cvl
    caravel apply . --report /tmp/secret/report-$v
  done
)
[ "$(cat /proc/sys/kernel/domainname)" = SECONDVALUE ] || fail "the secret was not set"
echo '(none)' >/proc/sys/kernel/domainname

# Another file that wins at the next restart gets a warning, and one that does not, or that agrees, gets none.
warns() { # yes|no WHAT
  local said=no
  echo "$T, value=222}" >/tmp/t.cvl; caravel apply /tmp/t.cvl >/dev/null 2>&1; caravel apply /tmp/t.cvl 2>&1 | grep -q "at the next restart" && said=yes
  [ $said = "$1" ] || bug "warning is $said: $2"
  boot; if [ "$1" = yes ]; then ! grep -qx 222 $live || bug "warned for nothing: $2"; else grep -qx 222 $live || bug "no warning: $2"; fi
}
if [ -x /usr/lib/systemd/systemd-sysctl ]; then
  late=zzzz.conf
  clean; reset; warns no "no other file"
  echo 'net.ipv4.tcp_keepalive_time = 111' >$d/zz.conf; warns no "one that comes earlier"
  echo 'net.ipv4.tcp_keepalive_time=222' >$d/$late; warns no "the same value"
  echo '#net.ipv4.tcp_keepalive_time = 111' >$d/$late; warns no "a comment"
  echo ' net/ipv4/tcp_keepalive_time = 111' >$d/$late; warns yes "with slashes"
  echo '-net.ipv4.tcp_keepalive_time = 111' >$d/$late; warns yes "with a minus"
  clean; echo 'net.ipv4.tcp_keepalive_time = 111' >/usr/lib/sysctl.d/$late; warns yes "in /usr/lib"
  : >$d/$late; warns no "one that is hidden by an empty file"
  echo 'net.ipv4.tcp_keepalive_time = 111' >$d/zzzz.txt; warns no "not a .conf"
  clean; reset
fi
grep -q FIRSTVALUE /tmp/secret/report-SECONDVALUE && bug "the report shows the old secret"
[ $bugs = 0 ] || fail "$bugs failures"
