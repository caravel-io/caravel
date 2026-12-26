#!/usr/bin/env bash
# Runs as root inside a test container: Exec as another user.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
E=caravel.core.Exec

run "user \"deploy\" does not exist" "$E{command='true', user='deploy'}"
# In check mode an earlier step may be what creates the user.
run "2 would change" "$E{command='useradd deploy'} $E{command='true', user='deploy', onlyif='true'}" --check

groupadd deployers
useradd -m -G deployers deploy
install -d -o deploy -m 0700 /srv/deploy
run "1 changed" "$E{
  command = '{ id -un; id -gn; id -Gn; echo \$HOME \$USER \$LOGNAME \$EXTRA; pwd; } > who',
  user = 'deploy', cwd = '/srv/deploy', environment = { EXTRA = 'extra' },
  onlyif = 'test \$(id -un) = deploy', unless = 'test \$(id -u) = 0',
}"
[ "$(stat -c %U /srv/deploy/who)" = deploy ] || fail "the file has the wrong owner"
diff - /srv/deploy/who <<'END' || fail "wrong identity"
deploy
deploy
deploy deployers
/home/deploy deploy deploy extra
/srv/deploy
END
echo "  user, groups, environment ok"

run "1 changed" "$E{user = 'deploy', command = [=[
  ! cat /etc/shadow 2>/dev/null && grep -q '^CapEff:[[:space:]]*0*\$' /proc/self/status ]=]}"
run "exit status: 7" "$E{command='exit 7', user='deploy'}"
run "1 changed" "$E{command='test \$(id -u) = 0', user='root'}"
echo "  no privileges left ok"

run "timed out" "$E{command='sleep 98 & sleep 98', user='deploy', timeout=1}"
pgrep -u deploy sleep >/dev/null && fail "a timeout left a process behind"
echo "  timeout ok"
