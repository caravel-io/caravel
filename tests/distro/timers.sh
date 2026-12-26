#!/usr/bin/env bash
# Runs as root inside a systemd test container: Timer.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
T=caravel.core.Timer
units=/etc/systemd/system
id ticker >/dev/null 2>&1 || useradd --create-home ticker
rm -rf /tmp/timer && mkdir -m 777 /tmp/timer

# A command with everything that systemd or the shell could misread.
cat >/tmp/command <<'EOF'
name="50% \"off\" $((1 + 2))"
printf '%s|%s|%s|%s\n' "$name" "$HOME" "$(id -un)" 'a\b;c' >/tmp/timer/out
EOF
C="$T{name='tick', command=[==[$(cat /tmp/command)]==], schedule='daily', user='ticker'}"
run "1 would change" "$C" --check
[ ! -e $units/tick.timer ] || fail "check mode wrote a unit"
run "1 changed" "$C"
run "1 unchanged, 0 changed" "$C"
[ "$(systemctl is-enabled tick.timer) $(systemctl is-active tick.timer)" = "enabled active" ] || fail "not scheduled"
[ ! -e /tmp/timer/out ] || fail "ran when it was declared"
run "2 resources" "local t = $C; t.run()"
[ "$(cat /tmp/timer/out)" = '50% "off" 3|/home/ticker|ticker|a\b;c' ] || { cat /tmp/timer/out; fail "wrong command"; }
[ "$(stat -c '%U %a' $units/tick.timer $units/tick.service | sort -u)" = "root 644" ] || fail "wrong owner or mode"
echo "  scheduling and running ok"

# A new schedule takes effect, and the timer really fires.
rm /tmp/timer/out
run "1 changed" "${C/daily/*:*:0\/2}"
for _ in $(seq 100); do [ -e /tmp/timer/out ] && break; sleep 1; done
[ -e /tmp/timer/out ] || { systemctl list-timers --all; fail "the timer did not fire"; }
echo "  firing ok"

# What others changed is put back.
systemctl disable --now tick.timer >/dev/null 2>&1
run "enabled, active)" "$C"
echo '# x' >>$units/tick.timer
run "1 changed" "$C"
grep -q '# x' $units/tick.timer && fail "an edit was kept"
# Written, but the last run stopped before systemd read it.
echo '# x' >>$units/tick.timer; systemctl daemon-reload
sed -i '/# x/d' $units/tick.timer; touch -d '+2 seconds' $units/tick.timer
run "daemon-reload" "$C"
echo "  repairing ok"

run "invalid schedule" "$T{name='bad', command='true', schedule='sometimes'}"
run "does not exist" "$T{name='bad', command='true', schedule='daily', user='nobody-here'}"
run "choose another name" "$T{name='systemd-tmpfiles-clean', command='true', schedule='daily'}"
[ -z "$(ls $units/bad.* 2>/dev/null)" ] || fail "left units behind"
run "it broke" "local t = $T{name='breaks', command='echo it broke; exit 3', schedule='daily'}; t.run()"
grep -q "Persistent=yes" $units/breaks.timer && fail "persistent by default"
run "1 changed" "$T{name='breaks', command='echo it broke; exit 3', schedule='daily', persistent=true}"
grep -q "Persistent=yes" $units/breaks.timer || fail "not persistent"
echo "  errors ok"

for name in tick breaks; do
  run "1 changed" "$T{name='$name', ensure='absent'}"
  run "0 changed" "$T{name='$name', ensure='absent'}"
done
[ -z "$(ls $units/tick.* $units/timers.target.wants/tick.* 2>/dev/null)" ] || fail "left units behind"
systemctl is-active tick.timer >/dev/null && fail "still scheduled"
userdel --remove ticker 2>/dev/null || true
echo "  removing ok"
