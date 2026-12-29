#!/usr/bin/env bash
# Runs as root inside a test container: Exec, its guards, users, output, timeouts and signals.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
E=caravel.core.Exec
w=/tmp/exec-test
rm -rf $w && mkdir -m 777 $w
id worker >/dev/null 2>&1 || useradd -m worker

# Guards: `creates` comes first, before a folder, user or guard that is not there.
run "1 unchanged" "$E{command='touch $w/no', creates='/etc/passwd', cwd='/none', user='none', unless='nosuch'}"
run "1 unchanged" "$E{command='touch $w/no', unless='true'}"
run "1 unchanged" "$E{command='touch $w/no', onlyif='false'}"
run "1 unchanged" "$E{command='touch $w/no', unless='false', onlyif='false', creates='/none'}"
run 'guard "nosuch" could not run (exit status: 127)' "$E{command='touch $w/no', unless='nosuch'}"
run 'could not run (signal: 15 (SIGTERM))' "$E{command='touch $w/no', onlyif='kill \$\$'}"
run 'guard "sleep 9"' "$E{command='touch $w/no', onlyif='sleep 9', timeout=1}"
run "timed out after 1 s" "$E{command='touch $w/no', unless='sleep 9', timeout=1}"
run "1 would change" "$E{command='touch $w/no', unless='nosuch'}" --check
run "1 would change" "$E{command='touch $w/no', unless='false', onlyif='true', creates='/none'}" --check
[ ! -e $w/no ] || fail "a guard did not stop it, or --check ran it"
echo "  guards ok"

# The environment is the same whoever starts Caravel, and from wherever.
echo "local e = $E{command='env | sort; umask; pwd', environment={B='1\\n\$(id) \"q\"'}} print(e.stdout)" >/tmp/t.cvl
first=$(caravel apply /tmp/t.cvl | grep -v ' in ')
mkdir $w/gone
second=$(cd $w/gone && rmdir $w/gone && umask 077 && LC_ALL=de_DE TZ=Asia/Tokyo HOME=/x TOKEN=x PATH=/x:$PATH caravel apply /tmp/t.cvl | grep -v ' in ')
third=$(env -i "$(command -v caravel)" apply /tmp/t.cvl | grep -v ' in ')
[ "$first" = "$second" ] && [ "$first" = "$third" ] || { diff <(echo "$first") <(echo "$second"); fail "the environment differs"; }
for want in 'B=1' '$(id) "q"' HOME=/root LANG=C.UTF-8 LC_ALL=C.UTF-8 0022; do
  grep -qxF -- "$want" <<<"$first" || { echo "$first"; fail "no $want in the environment"; }
done
echo "  environment ok"

# Output: kept up to 1 MiB, written out on screen, and no way to hold up the run.
run "1044480" "local e = $E{command='head -c 20000000 /dev/zero | tr \"\\\\\\\\0\" x'} print(#e.stdout)"
run 'a\u{0}b\u{1b}[31m' "local e = $E{command='printf \"a\\\\\\\\000b\\\\\\\\033[31m\"'} print(e.stdout)"
run '\u{1b}]0;x\u{7}' "$E{command='printf \"\\\\\\\\033]0;x\\\\\\\\007\" >&2; exit 1'}"
run "1 changed" "$E{command='sleep 71 & echo started'}"
grep -qE ' in [0-9]{1,3} ms' <<<"$out" || { echo "$out"; fail "waited for a background process"; }
run "1 changed" "$E{command='true'}" # The one in the background does not hold the lock.
pkill -f 'sleep 71' || fail "a background process was stopped"
run "1 changed" "$E{command='cat; ! read x'}"
echo "  output and input ok"

# Exit codes.
run "command failed (exit status: 3): no" "$E{command='echo no >&2; exit 3'}"
run "3	no" "local e = $E{command='printf no; exit 3', returns={0, 3}} print(e.exit_code, e.stdout)"
run "command failed (exit status: 0)" "$E{command='true', returns={3}}"
run "command failed (exit status: 127)" "$E{command='nosuch'}"
run "command failed (exit status: 126)" "$E{command='/etc/passwd'}"
run "command failed (signal: 9 (SIGKILL))" "$E{command='kill -9 \$\$'}"
run "1 changed" "$E{command='echo x >>$w/tries; test \$(wc -l <$w/tries) -ge 3', tries=3}"
[ "$(wc -l <$w/tries)" = 3 ] || fail "wrong number of attempts"
echo "  exit codes ok"

# Whatever it does, a timeout ends the group of a command.
for c in 'sleep 72 & sleep 72' 'trap "" TERM; while :; do sleep 0.1; done; sleep 72' 'f() { sleep 0.2; f & }; f & sleep 72' \
  'kill -STOP $$; sleep 72'; do
  run "timed out after 1 s" "$E{command=[=[$c]=], timeout=1}"
  ! pgrep -f 'sleep (72|0\.2)|trap "" TERM' >/dev/null || fail "a timeout left something of: $c"
done
for signal in TERM INT HUP QUIT; do
  echo "$E{command='touch $w/on; sleep 73; true'} $E{command='touch $w/after'}" >/tmp/t.cvl
  rm -f $w/on
  caravel apply /tmp/t.cvl --report $w/r.json >$w/out 2>&1 &
  while [ ! -e $w/on ]; do sleep 0.05; done
  ignored=$(grep SigIgn "/proc/$!/status") began=$SECONDS
  # Seen once, on Rocky 9 (2026-12-28), and not in 3,000 tries after that. So say all there is to know.
  kill -$signal $! && ! wait $! || { cat $w/out $w/r.json; fail "$signal: succeeded after $((SECONDS - began)) s, $ignored"; }
  grep -q "interrupted while running" $w/out && grep -q interrupted $w/r.json || fail "$signal: does not say so"
  ! pgrep -f 'sleep 73' >/dev/null && [ ! -e $w/after ] || fail "$signal: something still runs"
done
echo "  timeouts and signals ok"

# The handle, `run`, and secrets.
run "false	nil	nil	true	0	hi" "local e = $E{command='printf hi', on_demand=true}
  local a, b, c = e.changed, e.exit_code, e.stdout e.run() print(a, b, c, e.changed, e.exit_code, e.stdout)"
run "3 changed" "local m = $E{command='echo x >>$w/m', on_demand=true}
  $E{command='true', on_change=m.run} $E{command='true', on_change={m.run, m.run}}"
[ "$(wc -l <$w/m)" = 1 ] || fail "on_change ran it more than once"
S="environment={P='s3cret'}, sensitive=true, user='worker'"
for c in "command='echo s3cret; exit 1'" "command='true', unless='echo s3cret; exit 127'" "command='s3cret', timeout='s3cret'" \
  "command='ps -efww >$w/ps; grep -a . /proc/[0-9]*/cmdline | tr \"\\\\\\\\0\" \" \" >>$w/ps'"; do
  run "Exec" "$E{$c, $S}" --verbose --report $w/r.json
  ! grep -q s3cret <<<"$out" && ! grep -q s3cret $w/r.json || fail "showed a secret: $c"
done
grep -q "ps -efww" $w/ps && ! grep s3cret $w/ps || fail "a secret in environment was in the list of processes"
echo "  handle and secrets ok"

bugs=0
bug() { echo "FAIL: $*" >&2; bugs=$((bugs + 1)); }
try() { echo "$1" >/tmp/t.cvl; shift; out=$(caravel apply /tmp/t.cvl "$@" 2>&1) || true; }

# Was a bug: setpriv, still root, gets the variables of `environment`, and so loads libraries of the user.
lib=$(ldd /usr/bin/setpriv | awk '/libcap-ng/ { print $3 }')
install -d -o worker ~worker/lib && install -o worker "$lib" ~worker/lib/
try "$E{command='true', user='worker',
  environment={LD_LIBRARY_PATH='/home/worker/lib', LD_DEBUG='libs', LD_DEBUG_OUTPUT='$w/ld'}}"
! grep -qs "calling init: /home/worker/lib" $w/ld.* || bug "root ran code from a library of the user"

# Was a bug: a command can use the terminal of whoever started Caravel, and read what is typed there.
if command -v script >/dev/null; then
  echo "$E{command='{ : </dev/tty; } 2>/dev/null && touch $w/tty; true', user='worker'}" >/tmp/t.cvl
  script -qec "caravel apply /tmp/t.cvl" /dev/null </dev/null >/dev/null || true
  [ ! -e $w/tty ] || bug "a command of another user has root's terminal"
fi

# Was a bug: only the shell gets time to stop. What it runs is killed as soon as the shell is gone.
try "$E{command=[=[sh -c 'trap \"sleep 0.3; touch $w/tidy; exit\" TERM; while :; do sleep 0.1; done'; true]=], timeout=1}"
[ -e $w/tidy ] || bug "a command was killed before it could clean up"

# Was a bug: /dev/stdout and /dev/stderr are files of root.
try "$E{command='echo x >/dev/stderr', user='worker'}"
grep -q "1 changed" <<<"$out" || bug "another user cannot write to /dev/stderr"
# Was a bug: declarations with the same command or name count as one in what is remembered.
rm -f /var/lib/caravel/state/owed.json
echo "local r = $E{name='reload', command='touch $w/reloaded', on_demand=true}
$E{sensitive=true, command='touch $w/once', creates='$w/once', on_change=r.run}
$E{command='test -e $w/go'}" >/tmp/first.cvl
caravel apply /tmp/first.cvl >/dev/null 2>&1 || true
try "$E{sensitive=true, command='true', on_change=function() end}"
touch $w/go
caravel apply /tmp/first.cvl >/dev/null
[ -e $w/reloaded ] || bug "another manifest's command made Caravel forget a reload"

# Was a bug: the end of the output is cut before secrets are hidden, so a part of one can be seen.
mkdir -p $w/p/data
(
  cd $w/p
  : >Caravel.toml
  caravel secrets init --name root
  echo 'return { pw = caravel.encrypt("CORRECTHORSEBATTERYSTAPLE") }' >data/common.cvl
  grep -q '^\[secrets.shared\]' Caravel.toml || printf '\n[secrets.shared]\n' >>Caravel.toml
  sed -i '/^\[secrets.shared\]/a "data/common.cvl" = []' Caravel.toml
  caravel secrets encrypt --yes data/common.cvl
) >$w/out 2>&1 || { cat $w/out; fail "could not encrypt"; }
echo "local d = require('data/common')
caravel.core.File{path='$w/conf', mode='0600', content=d.pw .. string.rep('x', 1985)}
$E{command='cat $w/conf; exit 1'}" >$w/p/init.cvl
out=$(caravel apply $w/p 2>&1) || true
! grep -q STAPLE <<<"$out" || bug "showed the end of a secret"

# Was a bug: an empty guard counts as one that succeeds, so the command never runs, without a word.
try "$E{command='true', unless=''}"
grep -q "failed: " <<<"$out" || bug "accepted unless = ''"

# Was a bug: only on RHEL, where the shell is bash: a signal ends the shell itself, so there is no 143.
printf '#!/bin/sh\nkill -TERM $$\n' >$w/killed && chmod +x $w/killed
try "$E{command='$w/killed', returns={143}}"
grep -q "1 changed" <<<"$out" || bug "a program ended by a signal has no exit code here"

# Was a bug: with two names for one uid, it gets the groups of the first name.
groupadd -f second && { id worker2 >/dev/null 2>&1 || useradd -M -o -u "$(id -u worker)" -g worker -G second worker2; }
try "local e = $E{command='id -Gn', user='worker2'} print(e.stdout)"
grep -q "worker second" <<<"$out" || bug "worker2 did not get its own groups"

# Was a bug: does not say what does not exist.
echo "$E{command='true'}" >/tmp/t.cvl
out=$(TMPDIR=/nonexistent caravel apply /tmp/t.cvl 2>&1) || true
grep -q "/nonexistent\|1 changed" <<<"$out" || bug "does not name the folder for temporary files"

# Was a bug: a command that begins with a dash is taken as an option of the shell.
try "$E{command='-c id'}"
! grep -qi "option" <<<"$out" || bug "took a command as an option"

userdel worker2 2>/dev/null || true
rm -rf $w
[ $bugs = 0 ] || fail "$bugs failures"
