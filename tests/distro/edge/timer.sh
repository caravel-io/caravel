#!/usr/bin/env bash
# Runs as root inside a systemd test container: Timer.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
T=caravel.core.Timer
units=/etc/systemd/system
w=/tmp/timer-test
rm -rf $w && mkdir -m 777 $w
id worker >/dev/null 2>&1 || useradd -m worker
J="name='job', command='true', schedule='daily'"

# Each thing that somebody can change by hand is noticed, and put back.
run "1 changed" "$T{$J, user='worker', mode='0600'}"
i=0
while read -r change; do
  i=$((i + 1))
  (cd $units && eval "$change") >/dev/null 2>&1
  run "1 would change" "$T{$J, user='worker', mode='0600'}" --check
  run "1 changed" "$T{$J, user='worker', mode='0600'}"
  run "1 unchanged, 0 changed" "$T{$J, user='worker', mode='0600'}"
  [ "$(systemctl is-active job.timer) $(systemctl is-enabled job.timer)" = "active enabled" ] || fail "not scheduled after: $change"
  [ "$(systemctl show -p User --value job.service)" = worker ] || fail "wrong user after: $change"
  [ "$(stat -c '%U %a' $units/job.* | sort -u)" = "root 600" ] || fail "wrong owner or mode after: $change"
  # systemd refuses to start a unit more than five times in ten seconds.
  systemctl reset-failed job.timer job.service 2>/dev/null || true
done <<'X'
systemctl stop job.timer
systemctl disable job.timer
rm job.service
rm job.timer; systemctl daemon-reload
rm job.timer job.service; systemctl daemon-reload
sed -i 's/^User=.*/User=nobody/' job.service; systemctl daemon-reload
sed -i 's/^OnCalendar=.*/OnCalendar=weekly/' job.timer; systemctl daemon-reload
chmod 666 job.service; chown worker job.timer
X
run "1 changed" "$T{name='job', ensure='absent'}"
echo "  repairing ok"

# The shell gets exactly the command.
cat >$w/command <<'X'
{ echo "a  b" 'c"d' \$x \\ %n %% ${HOME} `echo hi`; echo two | cat
	echo é 漢 \x41 'back\' "\n" "$0"; echo end\ ; pwd; } >/tmp/timer-test/out # %h $$
X
run "2 changed" "$T{name='odd', command=[==[$(cat $w/command)]==], schedule='daily'}.run()"
mv $w/out $w/got
(cd / && env -i HOME=/root PATH=/usr/bin /bin/sh -c "$(cat $w/command)")
cmp $w/got $w/out || fail "ran another command"
run "1 changed" "$T{name='odd', ensure='absent'}"
echo "  commands ok"

for bad in "schedule='*-13-01'" "schedule='daily; weekly'" "schedule='daily\\nUnit=x.service'" "schedule='%H'" "schedule='--help'" \
  "schedule='02:30 No/Where'" "user=''" "user='root\\nExecStartPre=id'" "command='a\\0b'" "mode='999'" "group='none-such'"; do
  run "0 changed, 1 failed" "$T.with{command='true', schedule='daily'}{name='bad', $bad}"
  [ -z "$(ls $units/bad.* 2>/dev/null)" ] || fail "left units behind: $bad"
done
for bad in a@b "a b" -a ../a a:b ""; do run "name can hold" "$T{name='$bad', command='true', schedule='daily'}"; done
systemctl mask job.timer >/dev/null 2>&1
run "0 changed, 1 failed" "$T{$J}"
systemctl unmask job.timer >/dev/null 2>&1
out=$(unshare -m sh -c 'mount -t tmpfs none /run; caravel apply /tmp/t.cvl' 2>&1) || true
grep -q "not been booted with systemd" <<<"$out" || fail "no word about systemd"
echo "  errors ok"

# Stopped halfway, at any moment: the next run repairs it.
for ms in 01 03 06 10 15 20; do
  echo "$T{name='cut$ms', command='true', schedule='daily'}" >/tmp/t.cvl
  caravel apply /tmp/t.cvl >/dev/null 2>&1 & sleep 0.$ms; kill -9 $! 2>/dev/null || true; wait $! 2>/dev/null || true
  caravel apply /tmp/t.cvl >/dev/null || fail "did not recover"
  run "1 unchanged" "$(cat /tmp/t.cvl)"
  [ "$(systemctl is-active cut$ms.timer) $(systemctl is-enabled cut$ms.timer)" = "active enabled" ] || fail "not scheduled"
  run "1 changed" "$T{name='cut$ms', ensure='absent'}"
done
# What a killed run left is taken away by the next one that writes the same file, an hour later.
find $units -name '.caravel-*' -exec touch -d '2 hours ago' {} +
for ms in 01 03 06 10 15 20; do
  for i in 1 2; do run "1 changed" "$T{name='cut$ms', command='true', schedule='daily'}"; run "1 changed" "$T{name='cut$ms', ensure='absent'}"; done
done
[ -z "$(ls -A $units | grep '^\.caravel-' || true)" ] || fail "left $(ls -A $units | grep '^\.caravel-')"
echo "  recovering ok"

bugs=0
bug() { bugs=$((bugs + 1)); echo "FAIL: $*"; }
try() { echo "$1" >/tmp/t.cvl; out=$(caravel apply /tmp/t.cvl 2>&1) || true; }

# Was a bug: a schedule that moves to a time that has passed today runs at once.
for persistent in false true; do
  M="name='moved', command='echo x >>$w/moved', persistent=$persistent"
  rm -f $w/moved
  try "$T{$M, schedule='$(date -d '+3 sec' +%T)'}"
  later=$(date -d '+5 sec' +%T)
  sleep 3.5; systemctl show moved.timer >/dev/null; sleep 2.5
  [ "$(cat $w/moved)" = x ] || fail "the first turn did not come"
  try "$T{$M, schedule='$later'}"
  sleep 1; systemctl show moved.timer >/dev/null; sleep 0.5
  [ "$(wc -l <$w/moved)" = 1 ] || bug "ran at a time that was never declared (persistent=$persistent)"
  try "$T{name='moved', ensure='absent'}"
  [ ! -e /var/lib/systemd/timers/stamp-moved.timer ] || bug "the stamp of a removed timer stayed"
done

# Was a bug: a service that somebody made by hand is replaced, and then deleted.
printf '[Service]\nExecStart=/bin/sleep 1000\n' >$units/theirs.service
try "$T{name='theirs', command='true', schedule='daily'}"
grep -q sleep $units/theirs.service || bug "replaced a service that is not from Caravel"
rm -f $units/theirs.*; systemctl daemon-reload

# Was a bug: ensure = "absent" stops the timer of a package.
systemctl start systemd-tmpfiles-clean.timer
try "$T{name='systemd-tmpfiles-clean', ensure='absent'}"
systemctl is-active -q systemd-tmpfiles-clean.timer || bug "stopped a timer of a package"
systemctl start systemd-tmpfiles-clean.timer

# Was a bug: systemd remembers that a timer is enabled, so a missing link is not noticed until it reads its units again.
try "$T{$J}"; try "$T{$J}"
rm $units/timers.target.wants/job.timer
try "$T{$J}"
[ -L $units/timers.target.wants/job.timer ] || bug "the timer is gone after a reboot, and Caravel says unchanged"
systemctl daemon-reload; try "$T{$J}"

# Was a bug: with the file of the timer gone, "absent" fails every time.
try "$T{$J}"; rm $units/job.timer
try "$T{name='job', ensure='absent'}"
grep -q "1 changed" <<<"$out" || bug "absent fails: $(head -1 <<<"$out")"
[ -z "$(find $units -name 'job.*')" ] || bug "left $(find $units -name 'job.*' | tr '\n' ' ')"
rm -f $units/timers.target.wants/job.timer $units/job.*; systemctl daemon-reload

# Was a bug: `run` does not run it if it is running already.
echo old >$w/conf
B="$T{name='busy', command='c=\$(cat $w/conf); sleep 3; echo \$c >>$w/busy', schedule='daily'}"
try "$B"; systemctl start --no-block busy.service; sleep 1; echo new >$w/conf
try "$B.run()"
grep -q new $w/busy || bug "run() waited for the old run, and did not start a new one"
try "$T{name='busy', ensure='absent'}"

# Was a bug: a removed timer whose last run failed stays in `systemctl --failed`.
try "$T{name='failing', command='exit 3', schedule='daily'}.run()"
try "$T{name='failing', ensure='absent'}"
! systemctl --failed --no-legend | grep -q failing || bug "a removed timer is still listed as failed"
systemctl reset-failed failing.service 2>/dev/null || true

# Was a bug: a schedule finer than a minute loses most of its turns.
try "$T{name='every-2s', command='echo x >>$w/often', schedule='*:*:0/2'}"
sleep 12
[ "$(cat $w/often 2>/dev/null | wc -l)" -ge 4 ] || bug "ran $(cat $w/often 2>/dev/null | wc -l) times in 12 s, instead of 6"
try "$T{name='every-2s', ensure='absent'}"; try "$T{name='job', ensure='absent'}"

# systemctl edit: what is declared comes back, and the rest stays.
try "$T{$J}"
for kind in service timer; do mkdir -p $units/job.$kind.d; done
printf '[Service]\nExecStart=\nExecStart=/bin/false\n' >$units/job.service.d/override.conf
printf '[Service]\nNice=5\n' >$units/job.service.d/nice.conf
printf '[Timer]\n OnCalendar = hourly\n' >$units/job.timer.d/override.conf
systemctl daemon-reload
run "override.conf removed" "$T{$J}"; run " 0 changed" "$T{$J}"
[ ! -e $units/job.service.d/override.conf ] && [ ! -e $units/job.timer.d/override.conf ] || fail "an override is still there"
[ "$(systemctl show -p Nice --value job.service)" = 5 ] || fail "took away what is not declared"
! systemctl cat job.timer job.service | grep -q "hourly\|/bin/false" || fail "systemd still has the override"
caravel history $units/job.service.d/override.conf | grep -q . || fail "the history does not have the override"
rm -r $units/job.service.d $units/job.timer.d

# Was a bug: systemd 249 to 255 does not say that there is a new drop-in, so it was never loaded.
systemctl daemon-reload; run " 0 changed" "$T{$J}"
mkdir -p $units/job.service.d; printf '[Service]\nNice=7\n' >$units/job.service.d/nice.conf
run "Timer job" "$T{$J}"
[ "$(systemctl show -p Nice --value job.service)" = 7 ] || fail "systemd did not load the drop-in"
run " 0 changed" "$T{$J}"
rm -r $units/job.service.d; run "Timer job" "$T{$J}"; run " 0 changed" "$T{$J}"

# timeout: a job that hangs is stopped.
for bad in 0 forever '1 fortnight' '5 m x' ''; do run "timeout must be" "$T{$J, timeout='$bad'}"; done
run "changed" "$T{name='job', command='sleep 60', schedule='daily', timeout='1s 500ms'}"
start=$SECONDS; run "failed" "$T{name='job', command='sleep 60', schedule='daily', timeout='1s 500ms'}.run()"
[ $((SECONDS-start)) -lt 20 ] || fail "ran for $((SECONDS-start)) s"
for ok in '1h 30min' 90 1.5h; do try "$T{$J, timeout='$ok'}"; done
[ "$(systemctl show -p TimeoutStartUSec --value job.service)" = "1h 30min" ] || fail "systemd has another limit"
try "$T{name='job', ensure='absent'}"

userdel -r worker 2>/dev/null || true
rm -rf $w
[ $bugs = 0 ] || fail "$bugs failures"
