#!/usr/bin/env bash
# Runs inside a systemd test container: more of Service. KEEP_GOING=1 shows all of them.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/../lib.sh"
fail() { echo "FAIL: $*" >&2; [ -n "${KEEP_GOING:-}" ] || exit 1; }
U=/etc/systemd/system
S=caravel.core.Service
F=caravel.core.File
SLEEP='ExecStart=/bin/sleep 9999'
WANTED='[Install]\nWantedBy=multi-user.target'
unit() { # NAME SERVICE-LINES [INSTALL-SECTION]
  printf "[Service]\n$2\n${3-$WANTED}\n" >"$U/$1.service"
  systemctl daemon-reload
}
file() { echo "$F{path='$U/$1.service', content='[Service]\\n$2\\n${3-$WANTED}\\n'}"; }

# Every ensure with every enable, from stopped and disabled, and back.
unit combo "$SLEEP"
for ensure in running stopped; do
  for enable in true false; do
    systemctl disable --now combo 2>/dev/null
    [ $ensure = running ] || systemctl start combo
    [ $enable = false ] || systemctl disable combo 2>/dev/null
    [ $enable = true ] || systemctl enable combo 2>/dev/null
    m="$S{name='combo', ensure='$ensure', enable=$enable}"
    run "1 would change" "$m" --check
    run "1 changed" "$m"
    run "1 unchanged" "$m"
    [ "$(systemctl is-active combo || true)" = "$([ $ensure = running ] && echo active || echo inactive)" ] || fail "$m: ensure"
    [ "$(systemctl is-enabled combo || true)" = "$([ $enable = true ] && echo enabled || echo disabled)" ] || fail "$m: enable"
  done
done
systemctl disable --now combo 2>/dev/null
echo "  ensure and enable together ok"

# A masked service that still runs can be stopped, and nothing else.
printf "[Service]\n$SLEEP\n$WANTED\n" >/usr/lib/systemd/system/veiled.service
systemctl daemon-reload
systemctl start veiled
systemctl mask veiled 2>/dev/null
run "is masked" "$S{name='veiled', enable=true}"
run "1 changed" "$S{name='veiled', ensure='stopped', enable=false}"
run "1 unchanged" "$S{name='veiled', ensure='stopped', enable=false}"
echo "  masked and running ok"

# Names are never options, patterns or shell code.
for name in --help '-web' 'a;touch /tmp/pwned' '$(touch /tmp/pwned)' 'com*' 'a/b' ''; do
  run "invalid service name" "$S{name='$name', ensure='stopped'}"
done
[ ! -e /tmp/pwned ] || fail "ran a name"
run "2 unchanged" "$S{name='combo'} $S{name='combo.service'}"
echo "  names ok"

# An edited drop-in is loaded before the restart.
environment() { tr '\0' '\n' <"/proc/$(systemctl show -p MainPID --value "$1")/environ"; }
unit dropin "$SLEEP"
mkdir -p $U/dropin.service.d
printf '[Service]\nEnvironment=ADDED=0\n' >$U/dropin.service.d/a.conf
systemctl daemon-reload
systemctl start dropin
run "Service dropin (daemon-reload, restarted)" "local s = $S{name='dropin'}
$F{path='$U/dropin.service.d/a.conf', content='[Service]\nEnvironment=ADDED=1\n', on_change=s.restart}"
sleep 0.2
environment dropin | grep -qx ADDED=1 || fail "drop-in not used"
echo "  drop-in ok"

# Was a bug: A copy in /etc of the unit of a package is not loaded.
printf "[Service]\n$SLEEP\n" >/usr/lib/systemd/system/vendor.service
systemctl daemon-reload
systemctl start vendor
run "Service vendor (" "local s = $S{name='vendor'} $F{path='$U/vendor.service', content='[Service]\n$SLEEP\nEnvironment=ADDED=1\n', on_change=s.restart}"
sleep 0.2
environment vendor | grep -qx ADDED=1 || fail "restarted with the old unit"
# Was a bug: Nor is a drop-in in a new directory, with systemd 249 to 255.
unit fresh "$SLEEP"
systemctl start fresh
run "Service fresh (" "local s = $S{name='fresh'}
$F{path='$U/fresh.service.d', ensure='directory'}
$F{path='$U/fresh.service.d/a.conf', content='[Service]\nEnvironment=ADDED=1\n', on_change=s.restart}"
sleep 0.2
environment fresh | grep -qx ADDED=1 || fail "restarted without the drop-in"

# Was a bug: A reload is dropped while the service starts.
echo old >/tmp/conf
printf '#!/bin/sh\ncp /tmp/conf /tmp/used\nsleep 2\nsystemd-notify --ready\nexec sleep 9999\n' >/tmp/slow
chmod +x /tmp/slow
unit slow 'Type=notify\nNotifyAccess=all\nExecStart=/tmp/slow\nExecReload=/bin/cp /tmp/conf /tmp/used'
systemctl start --no-block slow
sleep 0.5
run "changed: File" "local s = $S{name='slow'} $F{path='/tmp/conf', content='new', on_change=s.reload}"
sleep 3
[ "$(cat /tmp/used)" = new ] || fail "the service still uses the old configuration"

# Was a bug: The old definition decides, and no later run gets past it.
unit wasonce 'Type=oneshot\nExecStart=/bin/true'
systemctl enable wasonce 2>/dev/null
run "Service wasonce (daemon-reload, started)" "$(file wasonce "$SLEEP") $S{name='wasonce', ensure='running'}"
# Was a bug: 
unit install "$SLEEP" ''
systemctl start install
systemctl show -p UnitFileState install >/dev/null # as any earlier run did
run "Service install (" "$(file install "$SLEEP") $S{name='install', enable=true}"
# Was a bug: 
unit reloads "$SLEEP"
systemctl start reloads
run "Service reloads (daemon-reload, reloaded)" "local f = $(file reloads "$SLEEP\\nExecReload=/bin/true") $S{name='reloads', reload_if={f.changed}}"

# Was a bug: systemd remembers the state of a loaded unit.
unit cached "$SLEEP"
systemctl enable --now cached 2>/dev/null
systemctl show -p UnitFileState cached >/dev/null
rm $U/multi-user.target.wants/cached.service
run "1 changed" "$S{name='cached', enable=true}"

# Was a bug: It runs, and is reported as failed.
unit loop 'ExecStart=/bin/false\nRestart=always\nRestartSec=3s'
systemctl start loop
sleep 0.5
run "Service loop (daemon-reload, started)" "$(file loop "$SLEEP\\nRestart=always\\nRestartSec=3s") $S{name='loop', ensure='running'}"

# Was a bug: systemctl can enable it.
mkdir -p /opt/app
printf "[Service]\n$SLEEP\n$WANTED\n" >/opt/app/linked.service
run "2 changed" "$F{path='$U/linked.service', ensure='link', target='/opt/app/linked.service'} $S{name='linked', enable=true}"

# Disabling by an alias; the alias is gone then. Both names of one unit can be declared.
unit real "$SLEEP" "$WANTED\nAlias=nick.service"
systemctl enable real 2>/dev/null
run "2 unchanged" "$S{name='real'} $S{name='nick', ensure='stopped'}"
run "1 changed" "$S{name='nick', enable=false}"

# Was a bug: It still runs.
unit orphan "$SLEEP"
systemctl start orphan
rm $U/orphan.service
systemctl daemon-reload
run "1 changed" "$S{name='orphan', ensure='stopped'}"

# Was a bug: Only where systemd still reads SysV scripts.
if [ -e /usr/lib/systemd/system-generators/systemd-sysv-generator ] && [ -x /usr/lib/systemd/systemd-sysv-install ]; then
  mkdir -p /etc/init.d
  printf '#!/bin/sh\n### BEGIN INIT INFO\n# Provides: oldd\n# Required-Start:\n# Required-Stop:\n# Default-Start: 2 3 4 5\n# Default-Stop: 0 1 6\n### END INIT INFO\n# chkconfig: 2345 80 20\n# description: old\nexit 0\n' >/etc/init.d/oldd
  chmod +x /etc/init.d/oldd
  systemctl daemon-reload
  systemctl enable oldd >/dev/null 2>&1
  run "1 changed" "$S{name='oldd', enable=false}"
  ! systemctl is-enabled oldd >/dev/null 2>&1 || fail "the SysV service is still enabled"
fi

# A oneshot can be restarted while it runs, and is done after that.
unit once 'Type=oneshot\nExecStart=/bin/sleep 2'
systemctl start --no-block once
sleep 0.5
run "Service once (restarted)" "local s = $S{name='once'} s.restart()"

# One that failed too often starts after it was repaired.
unit often 'ExecStart=/bin/false'
for _ in $(seq 7); do systemctl start often 2>/dev/null || true; done
run "Service often (daemon-reload, started)" "$(file often "$SLEEP") $S{name='often', ensure='running'}"
# On every run, and one that is not running starts.
main_pid() { systemctl show -p MainPID --value "$1"; }
unit again "$SLEEP\nExecReload=/bin/sh -c 'echo x >>/tmp/again'"
rm -f /tmp/again
run "Service again (started)" "$S{name='again', ensure='restarted'}"
before=$(main_pid again)
run "Service again (restarted)" "$S{name='again', ensure='restarted'}" --check
[ "$(main_pid again)" = "$before" ] || fail "check mode restarted it"
run "Service again (restarted)" "$S{name='again', ensure='restarted'}"
[ "$(main_pid again)" != "$before" ] || fail "restarted did not restart it"
before=$(main_pid again)
run "Service again (reloaded)" "local s = $S{name='again', ensure='reloaded'} assert(s.ensure == 'running')"
[ "$(main_pid again):$(wc -l </tmp/again)" = "$before:1" ] || fail "reloaded"
systemctl stop again
run "Service again (started)" "$S{name='again', ensure='reloaded'}"
run "cannot be reloaded" "$S{name='real', ensure='running'} $S{name='combo', ensure='running'} $S{name='fresh', ensure='reloaded'}"
run "not found" "$S{name='nowhere', ensure='restarted'}"
echo "  restarted and reloaded ok"

# One that does not exist is stopped.
run "1 unchanged" "$S{name='nowhere', ensure='stopped', enable=false}"
run "not found" "$S{name='nowhere', ensure='stopped', enable=true}"
unit leaving "$SLEEP"
systemctl start leaving
gone="$S{name='leaving', ensure='stopped', enable=false} $F{path='$U/leaving.service', ensure='absent'}"
run "2 changed" "$gone"
systemctl daemon-reload
run "2 unchanged" "$gone"

# A restart that broke the service is not forgotten, and the next one can repair it.
echo 'exec sleep 9999' >/tmp/program
unit fragile 'ExecStart=/bin/sh /tmp/program'
systemctl start fragile
fragile() { echo "local s = $S{name='fragile'} $F{path='/tmp/program', content='$1', on_change=s.restart}"; }
run "did not stay running" "$(fragile 'echo sayings-of-the-log; exit 1')"
grep -q sayings-of-the-log <<<"$(caravel apply /tmp/t.cvl --report /tmp/report.json 2>&1)" || fail "no log on the screen"
grep -q "did not stay running" /tmp/report.json || fail "no error in the report"
! grep -q sayings-of-the-log /tmp/report.json || fail "the log is in the report"
run "2 changed" "$(fragile 'exec sleep 9999')"
[ "$(systemctl is-active fragile || true)" = active ] || fail "it was not started again"

# A run that stops before it gets to the service.
late() { echo "local f = $F{path='/tmp/late', content='$1'} ${2:-} $S{name='again', ensure='running', restart_if={f.changed}} ${3:-}"; }
stop="caravel.core.Exec{command='false'}"
run "2 changed" "$(late 1)"
run "1 failed" "$(late 2 "$stop")"
run "Service again (restarted)" "$(late 2)" --check
run "1 failed" "$(late 2 "" "$stop")"
before=$(main_pid again)
run "1 failed" "$(late 2 "" "$stop")"
run "2 unchanged" "$(late 2)"
[ "$(main_pid again)" = "$before" ] || fail "restarted more than once"
echo "  what a run did not get to ok"

# It would never end.
printf "[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart=/bin/sh -c 'caravel apply /tmp/self.cvl >/tmp/self.log 2>&1; true'\n" >$U/own-run.service
echo "$S{name='own-run', ensure='restarted'}" >/tmp/self.cvl
systemctl daemon-reload
systemctl start own-run
grep -q "restart itself in every run" /tmp/self.log || { cat /tmp/self.log; fail "restarted itself"; }

# Was a bug: The agent does not survive restarting itself, as the restart is still owed when it starts again.
mkdir -p /opt/own
caravel agent install >/dev/null
systemctl stop caravel-agent
echo "local s = $S{name='caravel-agent'} $F{path='/opt/own/trigger', content='x', on_change=s.restart}" >/opt/own/init.cvl
caravel config set manifest /opt/own/init.cvl >/dev/null
systemctl reset-failed caravel-agent 2>/dev/null || true
rm -f /opt/own/trigger
sleep 1 # other tests may have started it before
began=$(date +%s)
systemctl start caravel-agent
sleep 10
[ "$(systemctl is-active caravel-agent || true)" = active ] || fail "the agent is dead"
starts=$(journalctl -u caravel-agent --since "@$began" -o cat --no-pager | grep -c '^started, version')
[ "$starts" = 2 ] || fail "the agent started $starts times, instead of once and once more for the restart"
echo "  done"
