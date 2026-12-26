#!/usr/bin/env bash
# Runs inside a systemd test container: Service edge cases.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
unit() { # NAME SERVICE-LINES [INSTALL-LINES]
  printf '[Service]\n%b\n[Install]\nWantedBy=multi-user.target\n%b\n' "$2" "${3:-}" >"/etc/systemd/system/$1.service"
  systemctl daemon-reload
}
S=caravel.core.Service

unit good 'ExecStart=/bin/sleep 600' 'Alias=other.service'
run "1 changed" "$S{name='good', ensure='running', enable=true}"
run "1 unchanged" "$S{name='good', ensure='running', enable=true}"
run "1 changed" "local s = $S{name='other', ensure='stopped', enable=false}; assert(s.enable == false and s.ensure == 'stopped')"
echo "  start, stop, alias ok"

systemctl enable --runtime good >/dev/null 2>&1
run "1 changed" "$S{name='good', enable=false}"
[ "$(systemctl is-enabled good || true)" = disabled ] || fail "still enabled at runtime"
systemctl enable --runtime good >/dev/null 2>&1
run "1 changed" "$S{name='good', enable=true}"
[ "$(systemctl is-enabled good)" = enabled ] || fail "not persistently enabled"
systemctl disable good >/dev/null 2>&1
echo "  enabled-runtime ok"

# Enabled, because an old systemd (RHEL 8) forgets an idle unit nothing refers to, and
# then reads the new file without needing a daemon-reload.
systemctl enable good >/dev/null 2>&1
printf '[Service]\nExecStart=/bin/sleep 601\n' >/etc/systemd/system/good.service
run "changed: Service good (daemon-reload, started)" "$S{name='good', ensure='running'}"
pgrep -f 'sleep 601' >/dev/null || fail "old unit definition was started"
systemctl stop good
systemctl disable good >/dev/null 2>&1
echo "  daemon-reload ok"

unit quits 'ExecStart=/bin/false'
run "did not stay running" "$S{name='quits', ensure='running'}"
unit loops 'ExecStart=/bin/false\nRestart=always\nRestartSec=200ms' 
run "did not stay running" "$S{name='loops', ensure='running'}"
run "1 changed" "$S{name='loops', ensure='stopped'}"
sleep 1
case "$(systemctl is-active loops || true)" in inactive | failed) ;; *) fail "still looping" ;; esac
echo "  crashing services ok"

unit once 'Type=oneshot\nExecStart=/bin/true'
run "oneshot" "$S{name='once', ensure='running'}"
unit hidden 'ExecStart=/bin/sleep 600'
rm /etc/systemd/system/hidden.service
ln -s /dev/null /etc/systemd/system/hidden.service
systemctl daemon-reload
run "is masked" "$S{name='hidden', ensure='running'}" --check
run "is masked" "$S{name='hidden', ensure='running'}"
run "not found" "$S{name='nothing', ensure='running'}" --check
run "is a template" "$S{name='x@', ensure='running'}"
echo "  oneshot, masked, missing ok"

printf '[Service]\nExecStart=/bin/sleep 600\nExecReload=/bin/sh -c "echo reload >>/tmp/reloads"\n' >/etc/systemd/system/web.service
printf '[Service]\nExecStart=/bin/sleep 600\n' >/etc/systemd/system/plain.service
systemctl daemon-reload
rm -f /tmp/reloads /tmp/a /tmp/b
pid() { systemctl show -p MainPID --value web; }
reloads() { wc -l </tmp/reloads 2>/dev/null || echo 0; }
F=caravel.core.File

# Stopped services are never started by these.
run "1 changed" "local w = $S{name='web'}; $F{path='/tmp/a', content='1', on_change=w.restart}; w.reload(); assert(w.ensure == 'stopped')"
[ "$(systemctl is-active web || true)" = inactive ] || fail "restart or reload started the service"

# Starting it needs no extra reload.
run "2 changed" "local f = $F{path='/tmp/b', content='1'}; $S{name='web', ensure='running', reload_if={f.changed}}"
[ "$(reloads)" = 0 ] || fail "reloaded a service it had just started"

# Two changed files, one reload, at the end.
run "3 changed" "local w = $S{name='web', ensure='running'}; $F{path='/tmp/a', content='2', on_change=w.reload}; $F{path='/tmp/b', content='2', on_change=w.reload}"
[ "$(reloads)" = 1 ] || fail "expected one reload, got $(reloads)"

# Restart supersedes reload.
before=$(pid)
run "3 changed" "local w = $S{name='web'}; $F{path='/tmp/a', content='3', on_change=w.reload}; $F{path='/tmp/b', content='3', on_change=w.restart}"
[ "$(reloads)" = 1 ] || fail "reload ran although a restart was queued"
[ "$(pid)" != "$before" ] || fail "not restarted"

# Check mode reports it and does nothing.
before=$(pid)
run "would change: Service web (restarted)" "local w = $S{name='web'}; $F{path='/tmp/a', content='4', on_change=w.restart}" --check
[ "$(pid)" = "$before" ] || fail "check mode restarted"

# Direct calls run every time, and update the handle.
run "2 changed" "local w = $S{name='web'}; local p = w.pid; assert(p); w.restart(); assert(w.pid ~= p and w.changed); w:reload()"
[ "$(reloads)" = 2 ] || fail "direct reload"

run "1 changed" "$S{name='web', reload_if={false, true}}"
[ "$(reloads)" = 3 ] || fail "reload_if"
run "1 unchanged" "$S{name='web', reload_if={false}}"
run "1 skipped" "local w = $S{name='web'}; $F{path='/tmp/a', content='5', on_change=w.reload}; caravel.core.Exec{command='false'}"
[ "$(reloads)" = 3 ] || fail "ran a queued reload after a failure"
run "cannot be reloaded" "local p = $S{name='plain', ensure='running'}; p.reload()"
systemctl stop web plain
echo "  restart and reload ok"
