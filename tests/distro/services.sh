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

printf '[Service]\nExecStart=/bin/sleep 601\n' >/etc/systemd/system/good.service
run "daemon-reload, ensure" "$S{name='good', ensure='running'}"
pgrep -f 'sleep 601' >/dev/null || fail "old unit definition was started"
systemctl stop good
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
