#!/usr/bin/env bash
# Runs as root inside a systemd test container: Cron.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
R=caravel.core.Cron
if command -v apt-get >/dev/null; then package=cron service=cron; else package=cronie service=crond; fi
id ticker >/dev/null 2>&1 || useradd --create-home ticker
rm -rf /tmp/cron && mkdir -m 777 /tmp/cron

# A command with what cron treats specially.
cat >/tmp/command <<'EOF'
printf '%s|%s|%s|%s' "100%" "$HOME" "$(id -un)" 'a\d;"b"' >/tmp/cron/out
EOF
C="$R{name='tick', command=[==[$(cat /tmp/command)]==], schedule='* 0-23 * jan-dec sun,mon,tue,wed,thu-sat', user='ticker'}"
I="caravel.core.Package{name='$package'}"
if [ ! -e /usr/sbin/$service ]; then
  run "declare the package \"$package\"" "$C"
  run "2 would change" "$I $C" --check
fi
run "failed" "$I error('stop')"
run "1 would change" "$C" --check
[ ! -e /etc/cron.d/tick ] || fail "check mode wrote a job"
# Installing cron does not start it everywhere.
systemctl start $service
run "2 changed" "caravel.core.Service{name='$service', ensure='stopped'} $C"
run "1 unchanged, 0 changed" "$C"
[ "$(stat -c '%U %a' /etc/cron.d/tick)" = "root 644" ] || fail "wrong owner or mode"

# As long as a command can be, with every escaped character counted twice.
long="echo $(head -c 960 /dev/zero | tr '\0' x) >/tmp/cron/long"
run "1 changed" "$R{name='long', command='$long', schedule='*/1 * * * *'}"
# What Debian's cron would ignore or change works elsewhere.
longer="echo $(head -c 1500 /dev/zero | tr '\0' x) >/tmp/cron/longer"
slashes="printf %s 'a\\\\b' >/tmp/cron/slashes"
if [ $package = cron ]; then
  run "over 990 bytes" "$R{name='longer', command='$longer', schedule='* * * * *'}"
  run "put the command in a script" "$R{name='slashes', command=[==[$slashes]==], schedule='* * * * *'}"
else
  run "1 changed" "$R{name='longer', command='$longer', schedule='* * * * *'}"
  run "1 changed" "$R{name='slashes', command=[==[$slashes]==], schedule='* * * * *'}"
fi
run "1 would change" "$R{name='newer', command='true', schedule='0~30 3 * * mon-sun'}" --check
systemctl start $service
for _ in $(seq 90); do [ -e /tmp/cron/out ] && [ -e /tmp/cron/long ] && break; sleep 1; done
[ "$(cat /tmp/cron/out)" = '100%|/home/ticker|ticker|a\d;"b"' ] || { cat /tmp/cron/out; fail "wrong command"; }
[ -s /tmp/cron/long ] || fail "a long command did not run"
if [ $package = cronie ]; then
  sleep 1
  [ -s /tmp/cron/longer ] || fail "a longer command did not run"
  [ "$(cat /tmp/cron/slashes)" = 'a\\b' ] || fail "backslashes were changed"
  run "2 changed" "$R{name='longer', ensure='absent'} $R{name='slashes', ensure='absent'}"
fi
echo "  installing and running ok"

echo '# x' >>/etc/cron.d/tick
run "1 changed" "$C"
grep -q '# x' /etc/cron.d/tick && fail "an edit was kept"
echo '@daily root true' >/etc/cron.d/theirs
run "not from Caravel" "$R{name='theirs', command='true', schedule='@daily'}"
run "1 changed" "$R{name='theirs', ensure='absent'}"
run "does not exist" "$R{name='bad', command='true', schedule='@daily', user='nobody-here'}"
run "not a valid hour" "$R{name='bad', command='true', schedule='0 25 * * *'}"
[ ! -e /etc/cron.d/bad ] || fail "left a bad job behind"
for name in tick long; do
  run "1 changed" "$R{name='$name', ensure='absent'}"
  run "0 changed" "$R{name='$name', ensure='absent'}"
done
[ ! -e /etc/cron.d/tick ] || fail "left a job behind"
userdel --remove ticker 2>/dev/null || true
echo "  repairing, errors and removing ok"
