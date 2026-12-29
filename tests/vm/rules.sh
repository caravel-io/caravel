#!/usr/bin/env bash
# Runs as root in the virtual machine: SelinuxBoolean, SelinuxLabel and SelinuxPort.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/root/t.cvl
  out=$(caravel apply /root/t.cvl ${3:-} 2>&1) || true
  # What failed is in the same line as "0 changed".
  case $want in *changed*) ! grep -q "^failed: " <<<"$out" || { echo "$out"; fail "failed: $2"; } ;; esac
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
B=caravel.core.SelinuxBoolean L=caravel.core.SelinuxLabel P=caravel.core.SelinuxPort
# Everything that can change: the rules, the compiled policy and the switches.
policy() {
  sha256sum /etc/selinux/targeted/policy/policy.*
  # A file that had rules keeps a comment.
  grep -hv '^#' /etc/selinux/targeted/contexts/files/file_contexts{,.homedirs,.local,.subs} | grep . | sha256sum
  getsebool -a
}
type() { stat -c %C "$1" | cut -d: -f3; }
is() { [ "$(type "$1")" = "$2" ] || fail "$1 has the type $(type "$1"), not $2"; }
# story.sh leaves a record that this one is off.
semanage boolean -D
# Have the policy compiled here once. That puts its parts in another order than in the image, without a
# difference that `sediff` finds. `semodule -B` does nothing on Rocky 10 when no rule changed.
semanage port -a -t http_port_t -p tcp 8099 && semanage port -d -p tcp 8099
before=$(policy)

[ "$(getsebool httpd_can_network_connect)" = "httpd_can_network_connect --> off" ]
T="$B{name='httpd_can_network_connect', value=true}"
run "1 would change" "$T" --check
[ "$(policy)" = "$before" ] || fail "check mode changed the policy"
run "(value false -> true, persistent true)" "$T"
run "0 changed" "$T"
[ "$(getsebool httpd_can_network_connect)" = "httpd_can_network_connect --> on" ] || fail "not on"
setsebool httpd_can_network_connect 0 # by hand, until the next restart
run "(value false -> true)" "$T"
run "(value true -> false, persistent true -> false)" "${T/true/false}"
run "0 changed" "${T/true/false}"
[ "$(policy)" = "$before" ] || fail "the policy is not as it was"
# What the policy says already is recorded too, or an update of the policy could change it.
run "(persistent true)" "$B{name='httpd_enable_cgi', value=true}"
run "0 changed" "$B{name='httpd_enable_cgi', value=true}"
[ "$(policy)" = "$before" ] || fail "recording it changed something"
run 'no boolean "no_such_thing"' "$B{name='no_such_thing', value=true}"
echo "  booleans ok"

run "1 would change" "$P{port=8081, type='http_port_t'}" --check
run "SelinuxPort 8081/tcp (created)" "$P{port=8081, type='http_port_t'}"
run "0 changed" "$P{port=8081, type='http_port_t'}"
semanage port -l -C -n | grep -Eq '^http_port_t +tcp +8081$' || fail "no rule for the port"
run "(type http_port_t -> ssh_port_t)" "$P{port=8081, type='ssh_port_t'}"
run "0 changed" "$P{port='8081', type='ssh_port_t'}"
run "rules cannot overlap" "$P{port='8080-8090', type='http_port_t'}"
run "1 changed" "$P{port=8081, protocol='udp', type='http_port_t'}"
run "1 changed" "$P{port='9500-9510', type='http_port_t'}"
run "0 changed" "$P{port='9500-9510', type='http_port_t'}"
# The policy has a rule for it.
run "1 changed" "$P{port=80, type='http_port_t'}"
run "0 changed" "$P{port=80, type='http_port_t'}"
run 'no type "http_prt_t"' "$P{port=8082, type='http_prt_t'}" --check
run "type must be only the type" "$P{port=8082, type='system_u:object_r:http_port_t:s0'}"
# This type is for files, which only semanage knows.
run "semanage failed" "$P{port=8082, type='etc_t'}"
for port in 8081 80 "'9500-9510'"; do run "1 changed" "$P{port=$port, ensure='absent'}"; done
run "1 would change" "$P{port=8081, protocol='udp', ensure='absent'}" --check
run "1 changed" "$P{port=8081, protocol='udp', ensure='absent'}"
run "0 changed" "$P{port=8081, protocol='udp', ensure='absent'}"
[ -z "$(semanage port -l -C -n)" ] || fail "rules left"
[ "$(policy)" = "$before" ] || fail "the policy is not as it was"
echo "  ports ok"

d=/srv/my.site+1
rm -rf $d /srv/site-link /srv/other && mkdir -p $d/uploads/old && touch $d/index.html $d/uploads/old/a
is $d/index.html var_t
S="$L{path='$d', type='httpd_sys_content_t'}"
U="$L{path='$d/uploads', type='httpd_sys_rw_content_t'}"
run "1 would change" "$S" --check
[ "$(policy)" = "$before" ] || fail "check mode changed the policy"
is $d/index.html var_t
# The inner folder first: its rule must go on counting.
run "SelinuxLabel $d/uploads (created)" "$U"
run "1 unchanged, 1 changed" "$U $S"
run "0 changed" "$S $U"
is $d httpd_sys_content_t
is $d/index.html httpd_sys_content_t
is $d/uploads httpd_sys_rw_content_t
is $d/uploads/old/a httpd_sys_rw_content_t
# Files made later, by Caravel and by others, and one that was moved here.
run "1 changed" "caravel.core.File{path='$d/uploads/b', content='b'}"
is $d/uploads/b httpd_sys_rw_content_t
touch $d/new && is $d/new httpd_sys_content_t
touch /root/moved && mv /root/moved $d/moved && is $d/moved admin_home_t
run "(1 relabeled)" "$S" --check
is $d/moved admin_home_t
run "(1 relabeled)" "$S"
is $d/moved httpd_sys_content_t
run "0 changed" "$S $U"
# Somebody adds a rule that counts instead.
semanage fcontext -a -t var_t '/srv/my.*'
run "(type var_t -> httpd_sys_content_t)" "$S"
run "0 changed" "$S $U"
is $d/uploads/b httpd_sys_rw_content_t
semanage fcontext -d '/srv/my.*'
# Containers have types of their own.
chcon -t container_file_t $d/new
run "0 changed" "$S"
is $d/new container_file_t
run "(type httpd_sys_content_t -> httpd_log_t)" "$L{path='$d', type='httpd_log_t'}"
is $d/index.html httpd_log_t
is $d/uploads/b httpd_sys_rw_content_t
ln -s $d /srv/site-link
run "declare $d instead" "$L{path='/srv/site-link', type='var_t'}"
run "declare /run/x/y instead" "$L{path='/var/run/x/y', type='var_t'}"
run "would stop the system" "$L{path='/etc', type='var_t'}"
run 'no type "nope_t"' "$L{path='$d', type='nope_t'}" --check
# Before there is anything, and links in the folder lead nowhere.
run "1 changed" "$L{path='/srv/other', type='httpd_sys_content_t'}"
mkdir -p /srv/other/links && ln -s /etc/passwd /srv/other/links/passwd && ln -s /etc /srv/other/links/etc
run "relabeled)" "$L{path='/srv/other', type='httpd_sys_content_t'}"
is /etc/passwd passwd_file_t
is /etc etc_t
is /etc/hosts net_conf_t
# A rule like one that the policy has.
run "1 changed" "$L{path='/var/www', type='httpd_sys_content_t'}"
run "0 changed" "$L{path='/var/www', type='httpd_sys_content_t'}"
for p in $d/uploads $d /srv/other /var/www; do run "removed" "$L{path='$p', ensure='absent'}"; done
run "0 changed" "$L{path='$d', ensure='absent'}"
is $d/index.html var_t
is $d/uploads/b var_t
[ -z "$(semanage fcontext -l -C -n)" ] || fail "rules left"
[ "$(policy)" = "$before" ] || fail "the policy is not as it was"
rm -r $d /srv/other /srv/site-link
echo "  labels ok"

mv /usr/sbin/semanage /root/semanage
run 'declare the package "policycoreutils-python-utils" first' "$P{port=8081, type='http_port_t'}"
run "2 would change" "caravel.core.File{path='/root/first'} $P{port=8081, type='http_port_t'}" --check
mv /root/semanage /usr/sbin/semanage
echo "caravel.core.SelinuxPort{port=8081, type='http_port_t'}" >/tmp/t.cvl
out=$(setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/nonexistent caravel apply /tmp/t.cvl --check 2>&1) || true
grep -q "needs root" <<<"$out" || fail "without root: $out"
rm /tmp/t.cvl
echo "  errors ok"
