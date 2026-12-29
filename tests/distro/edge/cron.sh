#!/usr/bin/env bash
# Runs as root inside a systemd test container: Cron. Waits up to three minutes, as cron does things once a minute.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
R=caravel.core.Cron
if command -v apt-get >/dev/null; then package=cron service=cron; else package=cronie service=crond; fi
w=/tmp/cron-test
rm -rf $w && mkdir -m 777 $w
id worker >/dev/null 2>&1 || useradd -m worker
usermod -s /usr/sbin/nologin worker
run "0 changed" "caravel.core.Package{name='$package'} print('0 changed')"
[ -e /usr/sbin/$service ] || fail "cron was not installed"
systemctl start $service
sleep 2 # See the last bug.
J="name='job', command='true', schedule='@daily'"

run "1 changed" "$R{$J}"
for change in "chmod 666 job" "chown worker job" "sed -i 's/true/false/' job" "sed -i 's/ root / worker /' job" "truncate -s 0 job" "rm job"; do
  (cd /etc/cron.d && eval "$change")
  run "1 would change" "$R{$J}" --check
  run "1 changed" "$R{$J}"
  run "1 unchanged, 0 changed" "$R{$J}"
  [ "$(stat -c '%U %a' /etc/cron.d/job) $(tail -1 /etc/cron.d/job)" = "root 644 @daily root true" ] || fail "not repaired after: $change"
done
for mode in 0600 0640 0400 0444; do run "1 changed" "$R{$J, mode='$mode'}"; run "1 unchanged" "$R{$J, mode='$mode'}"; done
echo "  repairing ok"

for bad in "mode='0666'" "mode='0744'" "mode='4644'" "schedule='* * * *'" "schedule='* * * * * *'" \
  "schedule='* * * * *\\n* * * * *'" "schedule='@daily root'" "command='a\\nb'" "command='a\\rb'" "command='100\\\\%'" "command=' '" \
  "user=''" "user='worker x'" "user='root\\n* * * * * root id'" "group='none-such'"; do
  run "0 changed, 1 failed" "$R.with{command='true', schedule='@daily'}{name='bad', $bad}"
  [ ! -e /etc/cron.d/bad ] || fail "left a job behind: $bad"
done
for bad in a.b "a b" a~ -a _a ../a ""; do run "name can hold" "$R{name='$bad', command='true', schedule='@daily'}"; done
echo "  errors ok"

# What really runs, and as whom.
now() { date +%-S; }
# Not around the moment when cron reads its files: see the last bug.
[ "$(now)" -lt 40 ] || sleep $((61 - $(now)))
[ "$(now)" -ge 3 ] || sleep 3
cat >$w/command <<'X'
{ echo "a  b" 'c"d' \$x 100% %n '%d' $HOME `echo hi` é "$(id -un)" "$PATH"; pwd; } >/tmp/cron-test/odd # 5%
X
run "1 changed" "$R{name='odd', command=[==[$(cat $w/command)]==], schedule='* * * * *', user='worker'}"
minute=$(($(date +%-M) + 1))
[ $minute -lt 60 ] || minute=0
declare -A schedules=([list]="$minute,$minute * * * *" [zero]="0$minute * * * *" [step]="*/1 * * * *" [spaces]="*   *  * * *"
  [names]="* * * jan-dec sun-sat" [either]="* * $(date +%-d) * $(($(date +%w) + 1))")
[ ${#minute} = 1 ] || schedules[zero]="$minute * * * *"
for name in "${!schedules[@]}"; do run "1 changed" "$R{name='$name', command='touch $w/$name', schedule='${schedules[$name]}'}"; done

bugs=0
bug() { bugs=$((bugs + 1)); echo "FAIL: $*"; }
try() { echo "$1" >/tmp/t.cvl; out=$(caravel apply /tmp/t.cvl 2>&1) || true; }

# These all are accepted, and never run or run at other times. The verdict comes after a minute.
weekday=$(date +%a | tr A-Z a-z)
declare -A wrong=([word]="@dialy" [capitals]="@DAILY" [unknown]="* * * * foo" [comment]="#* * * * *" [quoted]="\"* * * * *\""
  [variable]="A=b * * * *" [reversed]="31-30 * * * *" [range]="0-70 * * * *" [long]="* * * * monday" [slash]="*/0 * * * *"
  [nth]="* * * * $weekday#$((($(date +%-d) - 1) / 7 + 2))" [fraction]="$minute.5 * * * *")
accepted=
for name in $(printf '%s\n' "${!wrong[@]}" | sort); do
  try "$R{name='x$name', command='touch $w/x$name', schedule=[==[${wrong[$name]}]==]}"
  grep -q "1 changed" <<<"$out" && accepted+=" $name"
done
long=$(printf 'n%.0s' $(seq 244))
try "$R{name='$long', command='touch $w/longname', schedule='* * * * *'}"
grep -q "1 changed" <<<"$out" && named=yes || named=no
sleep $((62 - $(now))); sleep 1
rm -f /etc/cron.d/nnn*

mv $w/odd $w/got || fail "the job did not run"
su -s /bin/sh worker -c "cd; PATH=$(sed -n 's/^PATH=//p' /etc/cron.d/odd) /bin/sh -c '. $w/command'" || fail "the shell"
cmp $w/got $w/odd || { cat $w/got $w/odd; fail "ran another command"; }
for name in "${!schedules[@]}"; do [ -e $w/$name ] || fail "did not run: ${schedules[$name]}"; done
echo "  running ok"

# Was a bug: schedules that cron refuses, or takes for something else, are accepted.
for name in $accepted; do
  if [ -e $w/x$name ]; then bug "accepted '${wrong[$name]}', and it runs at another time"; else bug "accepted '${wrong[$name]}', and it never runs"; fi
done
# Was a bug: a name that is too long.
[ $named = no ] || [ -e $w/longname ] || bug "accepted a name of 244 characters, and it never runs"
# Was a bug: one of over 245 stops the cron of Debian and Ubuntu, with all jobs of the system.
long=$(printf 'n%.0s' $(seq 255))
try "$R{name='$long', command='true', schedule='@daily'}"
systemctl restart $service; sleep 1
[ "$(systemctl show -p NRestarts --value $service) $(systemctl is-active $service)" = "0 active" ] || bug "a long name crashes cron"
rm -f /etc/cron.d/nnn*; systemctl reset-failed $service; systemctl restart $service
[ "$(systemctl is-active $service)" = active ] || fail "cron does not run any more"

# Was a bug: Debian's cron compares times in whole seconds, so it misses a job that is made in the second in which it reads the others.
sleep $((55 - $(now) % 55))
while [ "$(now)" -lt 55 ]; do sleep 0.2; done
while [ "$(now)" -ge 55 ]; do sleep 0.02; done
try "for i = 1, 16 do $R{name='race'..i, command='touch $w/race'..i, schedule='* * * * *'} caravel.core.Exec{command='sleep 0.08 # '..i} end"
sleep $((62 - $(now)))
sleep 1
ran=$(ls $w | grep -c race || true)
[ "$ran" = 16 ] || bug "$((16 - ran)) of 16 jobs are not known to cron, and Caravel says unchanged"

# A job that is there while cron is not running gets a warning, and a new one does not.
systemctl stop $service
run "1 changed" "$R{$J, user='root'}"; ! grep -q "not running" <<<"$out" || bug "warned of a new job"; run " 0 changed" "$R{$J, user='root'}"
grep -q "cron is not running" <<<"$out" || bug "no warning that cron is not running"
systemctl start $service
run " 0 changed" "$R{$J, user='root'}"; ! grep -q "not running" <<<"$out" || bug "warned although cron runs"

for file in /etc/cron.d/*; do [ "$(head -1 "$file")" != "# Managed by Caravel." ] || rm "$file"; done
userdel -r worker 2>/dev/null || true
rm -rf $w
[ $bugs = 0 ] || fail "$bugs failures"
