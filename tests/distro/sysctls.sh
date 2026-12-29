#!/usr/bin/env bash
# Runs as root inside a systemd test container: Sysctl. Only touches settings that each
# container has for itself.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
R=caravel.core.Sysctl
live=/proc/sys/net/ipv4/tcp_keepalive_time
file=/etc/sysctl.d/zzz-caravel-1-net.ipv4.tcp_keepalive_time.conf
T="$R{name='net.ipv4.tcp_keepalive_time'"

rm -rf /tmp/sysctl.d && { mv /etc/sysctl.d /tmp/sysctl.d 2>/dev/null || true; } # it may not be there
run "1 would change" "$T, value=1234}" --check
[ ! -e $file ] && [ "$(cat $live)" != 1234 ] || fail "check mode changed something"
run "1 changed" "$T, value=1234}"
[ "$(cat $live)" = 1234 ] || fail "not set"
[ "$(stat -c '%U %a' $file)" = "root 644" ] || fail "wrong owner or mode"
run "1 unchanged, 0 changed" "$T, value='1234'}"
# What happens at boot.
echo 4321 >$live
if [ -x /usr/lib/systemd/systemd-sysctl ]; then
  /usr/lib/systemd/systemd-sysctl $file
else
  sysctl -q -p $file
fi
[ "$(cat $live)" = 1234 ] || fail "the file does not set it"
echo 4321 >$live
run "(value " "$T, value=1234}"
[ "$(cat $live)" = 1234 ] || fail "not repaired"
run "1 changed" "$R{name='net/ipv4/ip_local_port_range', value='2000   60001', mode='0600'}"
run "0 changed" "$R{name='net.ipv4.ip_local_port_range', value='2000 60001', mode='0600'}"
echo "  setting and repairing ok"

run "did not accept" "$T, value='many'}"
run "turned \"0x10\" into \"16\"" "$T, value='0x10'}"
grep -q ' = 1234$' $file || fail "wrote a value that does not work"
run "has no setting" "$R{name='net.ipv4.no_such_thing', value=1}"
run "1 changed" "$T, value=1234} $R{name='net/ipv4/tcp_keepalive_time', value=1235}"
echo 'net.ipv4.ip_forward = 1' >/etc/sysctl.d/zzz-caravel-0-net.ipv4.ip_forward.conf
run "not from Caravel" "$R{name='net.ipv4.ip_forward', value=1}"
rm /etc/sysctl.d/zzz-caravel-0-net.ipv4.ip_forward.conf
run "1 changed" "$T, ensure='absent'}"
run "0 changed" "$T, ensure='absent'}"
run "1 changed" "$R{name='net.ipv4.ip_local_port_range', ensure='absent'}"
[ ! -e $file ] || fail "left the file behind"
[ ! -d /tmp/sysctl.d ] || cp -a /tmp/sysctl.d/. /etc/sysctl.d/
echo "  errors and removing ok"
