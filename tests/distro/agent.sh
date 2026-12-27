#!/usr/bin/env bash
# Runs inside a test container: the agent as a systemd service.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; systemctl status caravel-agent --no-pager -l >&2 || true; exit 1; }
# says WANT COMMAND...: run it and require WANT in the output.
says() {
  local want=$1 out
  shift
  out=$("$@" 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $*"; }
}
settings=/etc/caravel/config.toml
systemctl disable --now --quiet caravel-agent 2>/dev/null || true
rm -rf $settings /var/lib/caravel /tmp/agent-*

says "not running" caravel agent status
says "created $settings" caravel agent install
says "running since" caravel agent status
systemctl is-active --quiet caravel-agent || fail "not active"
systemctl is-enabled --quiet caravel-agent || fail "not enabled"
pid=$(systemctl show -p MainPID --value caravel-agent)
says "manifest: none" caravel agent status
says "nothing to apply" caravel agent once
says ", nothing to apply" caravel agent status

echo "caravel.core.Exec{command='id -u >>/tmp/agent-log'}" >/tmp/agent-a.cvl
printf 'manifest = "/tmp/agent-a.cvl"\ninterval = "1s"\n' >>$settings
says "1 changed" caravel agent once
# Again leaves alone what runs, and the settings.
says "the agent is running" caravel agent install
[ "$(systemctl show -p MainPID --value caravel-agent)" = "$pid" ] || fail "install restarted it"
grep -q agent-a $settings || fail "install replaced the settings"
systemctl restart caravel-agent
for _ in $(seq 100); do [ "$(wc -l </tmp/agent-log)" -lt 3 ] || break; sleep 0.1; done
[ "$(sort -u /tmp/agent-log)" = 0 ] || fail "not run by root"
[ "$(wc -l </tmp/agent-log)" -ge 3 ] || fail "does not run again"
echo "  install and runs ok"

# Others can look, but not touch.
other() { (cd / && setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/nonexistent "$@"); }
says "running since" other caravel agent status
says "/tmp/agent-a.cvl" other caravel facts caravel.manifest
says "use sudo" other caravel agent pause
says "this needs root" other caravel agent install
[ "$(stat -c %a /var/lib/caravel/run.lock)" = 600 ] || fail "others can hold the lock"
[ "$(stat -c %a /var/lib/caravel/report.json)" = 600 ] || fail "others can read the report"
echo "  other users ok"

says "paused until" caravel agent pause --for 1h "a test"
says ": a test" other caravel agent status
sleep 2.5
n=$(wc -l </tmp/agent-log)
sleep 2
[ "$(wc -l </tmp/agent-log)" = "$n" ] || fail "changes things while paused"
says "resumed" caravel agent resume
sleep 2.5
[ "$(wc -l </tmp/agent-log)" -gt "$n" ] || fail "does not go on"
echo "  pause ok"

systemctl kill -s KILL caravel-agent
sleep 1 # systemd does not wait until it is gone
says "not running" caravel agent status
systemctl reset-failed caravel-agent
systemctl start caravel-agent
sleep 1 # nor until it is ready
says "running since" caravel agent status
systemctl stop caravel-agent
[ "$(systemctl show -p Result --value caravel-agent)" = success ] || fail "stopping it is a failure"
says "stopped" journalctl -u caravel-agent --no-pager
systemctl disable --quiet caravel-agent
rm -rf $settings /tmp/agent-*
echo "  stopping ok"
