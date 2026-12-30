#!/usr/bin/env bash
# Runs inside a test container, after server.sh: commands that the server sends to this machine, with systemd, above all those that disturb
# the agent that runs them.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
fail() {
  echo "FAIL: $*" >&2
  journalctl -u caravel-server -u caravel-agent --no-pager -n 60 >&2 || true
  exit 1
}
soon() {
  local want=$1
  shift
  # A host waits for up to 80 seconds when the server was started again several times in a row.
  for _ in $(seq 200); do
    ! "$@" 2>&1 | grep -F -- "$want" >/dev/null || return 0
    sleep 0.5
  done
  says "$want" "$@"
}
other() { (cd / && setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/nonexistent "$@"); }
# send WANT COMMAND [OPTIONS...]: run it on this host, and require success and WANT. Anything else is a failure, also `unknown`.
send() {
  local want=$1
  shift
  out=$(caravel-server command run "$@" --hosts web1 2>&1) || fail "'$1' ended with $?: $out"
  found "$want" || fail "expected '$want' from '$1': $out"
}
scopes() { systemctl list-units --all --no-legend 'caravel-command-*'; }
newest() { caravel-server command list -n 1 --output json | sed -n 's/^ *"id": "\([0-9a-f]*\)".*/\1/p'; }

systemctl disable --now --quiet caravel-agent caravel-server 2>/dev/null || true
rm -rf /etc/caravel/{config,server}.toml /var/lib/caravel /var/lib/caravel-server /etc/systemd/system/caravel-agent.service /tmp/command-*
systemctl daemon-reload
if command -v dpkg >/dev/null; then dpkg -i /packages/caravel-server*.deb; else rpm -U --force /packages/caravel-server*.rpm; fi >/dev/null
caravel-server init localhost >/dev/null
caravel-server psk show | caravel agent enroll localhost --name web1 --psk-file - >/dev/null
soon "connected, as web1" caravel agent status

send "web1  ok  0" 'id -u'
send "/caravel-command-" 'cat /proc/self/cgroup'
send "ok  /" 'pwd'
soon ", by root: id -u" journalctl -u caravel-agent --no-pager
set +e
caravel-server command run 'exit 7' --hosts web1 >/tmp/command-out 2>&1
[ $? = 3 ] || fail "a failure is not 3: $(cat /tmp/command-out)"
set -e
echo "  a scope of its own ok"

# Nobody else sees the text while it runs, nor the files.
caravel-server command run 'sleep 4 # HUNTER2' --hosts web1 --sensitive >/dev/null 2>&1 &
watching=$!
# Not with a pipe to `grep`, which would find itself in the list. On Rocky 8, `sleep` is `/usr/bin/coreutils ... /usr/bin/sleep 4`. What sent the command has `sleep 4` in its line too.
for _ in $(seq 60); do
  seen=$(other ps -eo args)
  ! { grep -qE '(^|/)sleep 4$' <<<"$seen" && grep -q "agent command" <<<"$seen"; } || break
  sleep 0.1
done
kill $watching
grep -q "agent command" <<<"$seen" || fail "the command does not run: $seen"
grep -qE '(^|/)sleep 4$' <<<"$seen" || fail "what it starts does not run: $seen"
# What sends it is in the list for all to see, and is not on the host.
! grep -v "caravel-server command run" <<<"$seen" | grep HUNTER2 || fail "others can see the text"
says "Permission denied" other ls /var/lib/caravel/state/commands
! journalctl -u caravel-agent --no-pager | grep HUNTER2 || fail "it is in the journal"
echo "  the text stays with root ok"

# It disturbs the agent that started it, in every way there is.
send "ok  after" 'systemctl restart caravel-agent; sleep 1; echo after'
send "ok  back" 'systemctl stop caravel-agent; sleep 2; systemctl start caravel-agent; echo back'
kill_connection='for p in /proc/[0-9]*; do if grep -qzx connect $p/cmdline 2>/dev/null; then kill -9 ${p#/proc/} 2>/dev/null; fi; done'
send "ok  killed" "$kill_connection; echo killed"
soon "connected, as web1" caravel agent status
# As an upgrade does: another file has the place of the program. The connection of before still has to be able to start commands.
send "ok  replaced" 'cp -p /usr/local/bin/caravel /usr/local/bin/.new && mv /usr/local/bin/.new /usr/local/bin/caravel; echo replaced'
send "ok  still" 'echo still'
send "ok  upgraded" 'cp -p /usr/local/bin/caravel /usr/local/bin/.new && mv /usr/local/bin/.new /usr/local/bin/caravel
systemctl restart caravel-agent; echo upgraded'
soon "/caravel\\nsystemctl restart caravel-agent; echo upgraded" journalctl -u caravel-agent --no-pager
send "ok  the server" 'systemctl restart caravel-server; sleep 1; echo the server'
echo "  restarts and upgrades ok"

# It stops the agent, and nobody starts it. The result waits on the host.
caravel-server command run 'echo x >>/tmp/command-ran; systemctl stop caravel-agent; echo stopped' --hosts web1 >/dev/null 2>&1 &
watching=$!
for _ in $(seq 60); do [ ! -s /tmp/command-ran ] || break; sleep 0.5; done
id=$(newest)
[ -n "$id" ] || fail "no ID"
soon "inactive" systemctl is-active caravel-agent
for _ in $(seq 60); do [ ! -e "/var/lib/caravel/state/commands/$id.done" ] || break; sleep 0.5; done
kill $watching 2>/dev/null || true
says "web1  running" caravel-server command show "$id"
systemctl start caravel-agent
soon "web1  ok  stopped" caravel-server command show "$id"
[ "$(wc -l </tmp/command-ran)" = 1 ] || fail "it ran twice"
echo "  a result that waits ok"

# What is stopped is gone, and what the command leaves behind on purpose is not.
set +e
out=$(caravel-server command run 'echo $$ >/tmp/command-pid; sleep 100' --hosts web1 --timeout 1s 2>&1)
[ $? = 3 ] || fail "$out"
set -e
found "timed out" || fail "$out"
! kill -0 "$(cat /tmp/command-pid)" 2>/dev/null || fail "it still runs"
send "ok  started" 'nohup sleep 300 >/dev/null 2>&1 & echo $! >/tmp/command-pid; echo started'
sleep 1
kill -0 "$(cat /tmp/command-pid)" || fail "it was stopped"
kill "$(cat /tmp/command-pid)"
for _ in $(seq 20); do [ -n "$(scopes)" ] || break; sleep 0.5; done
[ -z "$(scopes)" ] || fail "scopes are left: $(scopes)"
echo "  stopping ok"

systemctl disable --now --quiet caravel-agent
if command -v dpkg >/dev/null; then dpkg -r caravel-server; else rpm -e caravel-server; fi >/dev/null 2>&1
rm -rf /etc/caravel/{config,server}.toml /var/lib/caravel /var/lib/caravel-server /tmp/command-*
