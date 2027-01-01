#!/usr/bin/env bash
# Runs inside a test container: the agent as a systemd service.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
fail() { echo "FAIL: $*" >&2; systemctl status caravel-agent --no-pager -l >&2 || true; exit 1; }
settings=/etc/caravel/config.toml
systemctl disable --now --quiet caravel-agent 2>/dev/null || true
rm -rf /etc/caravel /var/lib/caravel /tmp/agent-* /etc/systemd/system/caravel-agent.service
# Was a bug: a key that was made first closed the folder, and with it the settings, to all other users.
(umask 077; caravel secrets key create --host >/dev/null 2>&1)
[ "$(stat -c %a /etc/caravel/key.txt)" = 600 ] || fail "others can read the key"
rm -r /etc/caravel; caravel secrets key create --host >/dev/null 2>&1
[ "$(stat -c %a /etc/caravel /etc/caravel/key.txt | xargs)" = "755 600" ] || fail "wrong modes of the key or its folder"
systemctl daemon-reload

says "not running" caravel agent status
# Whoever can change the program or its settings would be root.
useradd -m planter
install -m 755 "$(command -v caravel)" /home/planter/caravel
says "another user can change /home/planter, and so what it does" /home/planter/caravel agent install
install -m 666 /dev/null /etc/caravel/open.toml
says "every user can change /etc/caravel/open.toml" caravel agent install --config /etc/caravel/open.toml
chmod 644 /etc/caravel/open.toml; chown planter /etc/caravel/open.toml
says "another user can change /etc/caravel/open.toml" caravel agent install --config /etc/caravel/open.toml
[ ! -e /etc/systemd/system/caravel-agent.service ] || fail "installed what another user can change"
rm /etc/caravel/open.toml $settings
userdel -r planter 2>/dev/null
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
[ "$(stat -c %a /var/lib/caravel/state/run.lock)" = 600 ] || fail "others can hold the lock"
[ "$(stat -c %a /var/lib/caravel/report.json)" = 600 ] || fail "others can read the report"
echo "  other users ok"

says "paused until" caravel agent pause --for 1h "a test"
says ": a test" other caravel agent status
sleep 2.5
n=$(wc -l </tmp/agent-log)
sleep 2
[ "$(wc -l </tmp/agent-log)" = "$n" ] || fail "changes things while paused"
says "1 would change" caravel agent once --check
says "needs a [source]" caravel agent once --branch x
says "resumed" caravel agent resume
sleep 2.5
[ "$(wc -l </tmp/agent-log)" -gt "$n" ] || fail "does not go on"
echo "  pause ok"

# Like systemd, which does not tell it where root's git settings are.
git init -q /tmp/agent-code
echo "print('from git')" >/tmp/agent-code/init.cvl
git -C /tmp/agent-code add -A
git -C /tmp/agent-code -c user.name=t -c user.email=t@example.org commit -qm x
git -C /tmp/agent-code branch -M main
printf '[url "/tmp/agent-code"]
  insteadOf = https://alias.invalid/code
' >/root/.gitconfig
printf 'manifest = "init.cvl"
[source]
git = "https://alias.invalid/code"
' >/tmp/agent-git.toml
echo 'state_dir = "/tmp/agent-state"' | cat - /tmp/agent-git.toml >/tmp/agent-own.toml
(
  umask 000
  says "from git" env -u HOME caravel agent once --config /tmp/agent-own.toml
  says "paused" caravel agent pause --config /tmp/agent-own.toml
)
rm /root/.gitconfig
echo "  git settings ok"

# From a real server: one that refuses is a failure, and one that does not answer is not. Both apply the last code.
if command -v apt-get >/dev/null; then
  apt-get install -y -q openssh-server openssh-client >/dev/null 2>&1
else
  dnf install -y -q openssh-server openssh-clients >/dev/null 2>&1
fi
ssh-keygen -A >/dev/null
mkdir -p /run/sshd
id agentgit >/dev/null 2>&1 || useradd --create-home agentgit
usermod -p '*' agentgit
home=/home/agentgit
rm -rf $home/*.git
git clone -q --bare /tmp/agent-code $home/code.git
chown -R agentgit: $home/code.git
ssh-keygen -q -t ed25519 -N '' -f /tmp/agent-key
install -d -m 700 -o agentgit $home/.ssh
allow() { install -m 600 -o agentgit "$1" $home/.ssh/authorized_keys; }
allow /tmp/agent-key.pub
listen() { /usr/sbin/sshd -p 2224 -o PidFile=/run/test-sshd-agent.pid -o AuthorizedKeysFile=.ssh/authorized_keys; }
listen
for _ in $(seq 100); do
  [ ! -s /run/test-sshd-agent.pid ] || ssh-keyscan -p 2224 127.0.0.1 2>/dev/null | grep . >/tmp/agent-hosts && break
  sleep 0.1
done
export GIT_SSH_COMMAND="ssh -F none -i /tmp/agent-key -o BatchMode=yes -o IdentitiesOnly=yes -o UserKnownHostsFile=/tmp/agent-hosts"
printf 'state_dir = "/tmp/agent-ssh"
manifest = "init.cvl"
[source]
git = "ssh://agentgit@127.0.0.1:2224/home/agentgit/code.git"
' >/tmp/agent-ssh.toml
once() { caravel agent once --config /tmp/agent-ssh.toml; }
refused() { # WHY
  ! out=$(once 2>&1) || { echo "$out"; fail "no failure: $1"; }
  grep -q "^from git" <<<"$out" || { echo "$out"; fail "did not apply the last code: $1"; }
  grep -qE "^failed: git ls-remote failed: .*$1" <<<"$out" || { echo "$out"; fail "does not say $1"; }
  says "failed: git ls-remote failed: " caravel agent status --config /tmp/agent-ssh.toml
  grep -qE "$1" <<<"$out" || { echo "$out"; fail "the status does not say $1"; }
  grep -q "git did not give the code" <<<"$out" || { echo "$out"; fail "the status has no old code"; }
  grep -qE "\"error\": \"git ls-remote failed: .*$1" /tmp/agent-ssh/report.json || fail "not in the report: $1"
}
out=$(once 2>&1) || { echo "$out"; fail "cannot use the server"; }
allow /dev/null
refused "Permission denied \(publickey"
allow /tmp/agent-key.pub
mv $home/code.git $home/away.git
refused "does not appear to be a git repository"
mv $home/away.git $home/code.git
mv /tmp/agent-hosts /tmp/agent-hosts.away
refused "Host key verification failed"
mv /tmp/agent-hosts.away /tmp/agent-hosts
kill "$(cat /run/test-sshd-agent.pid)"
for _ in $(seq 100); do [ -e /run/test-sshd-agent.pid ] || break; sleep 0.1; done
out=$(once 2>&1) || { echo "$out"; fail "a server that is down is a failure"; }
found "Connection refused" || { echo "$out"; fail "the server is not down"; }
found "from git" || { echo "$out"; fail "did not apply the last code"; }
says "git could not be reached" caravel agent status --config /tmp/agent-ssh.toml
listen
for _ in $(seq 100); do ssh-keyscan -p 2224 127.0.0.1 2>/dev/null | grep -q . && break; sleep 0.1; done
out=$(once 2>&1) || { echo "$out"; fail "the server is back"; }
! grep -q "last code" <<<"$out" || { echo "$out"; fail "still uses the last code"; }
kill "$(cat /run/test-sshd-agent.pid)"
unset GIT_SSH_COMMAND
echo "  git over ssh ok"
# Nobody else can write to what it keeps, or read more than the status needs.
[ -z "$(find /tmp/agent-state ! -type l -perm /022)" ] || { find /tmp/agent-state -ls; fail "others can write"; }
[ "$(cd /tmp/agent-state/state && find . -type f -perm /044 | sort | tr '\n' ' ')" = "./last-run.json ./pause.json " ] ||
  { ls -l /tmp/agent-state/state; fail "others can read too much"; }
[ "$(stat -c '%a' /tmp/agent-state/project /tmp/agent-state/report.json | tr '\n' ' ')" = "700 600 " ] ||
  fail "others can read the code or the report"
echo "  rights of its files ok"

# Only the main process, as if it had crashed; systemd then ends the others. To kill all of them at once sometimes fails with
# "Input/output error" in systemd 252, in any service whose programs are just ending, although all of them are gone.
systemctl kill --kill-who=main -s KILL caravel-agent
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
