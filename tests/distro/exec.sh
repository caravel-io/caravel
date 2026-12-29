#!/usr/bin/env bash
# Runs as root inside a test container: Exec as another user.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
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

# Programs are not looked for where the user says, and get nothing else of theirs.
run " changed" "caravel.core.Package{name='bash'}" # some images say that it only came along with others
mkdir -p /tmp/planted
for tool in systemctl dpkg-query rpm apt-get dnf git; do
  printf '#!/bin/sh\necho %s >>/tmp/planted/ran\nexit 1\n' "$tool" >"/tmp/planted/$tool"
done
chmod 755 /tmp/planted/*
(
  export PATH="/tmp/planted:$PATH" TOKEN=private
  run "1 unchanged" "caravel.core.Service{name='systemd-journald'}"
  run "1 unchanged" "caravel.core.Package{name='bash'}"
  run "1 changed" "caravel.core.File{
    path = '/srv/deploy/checked', content = 'x', validate = 'test -z \"\$TOKEN\" && test -s %s' }"
)
[ ! -e /tmp/planted/ran ] || fail "ran a program from the user's PATH: $(cat /tmp/planted/ran)"
rm -r /tmp/planted
echo "  other programs ok"

run "timed out" "$E{command='sleep 98 & sleep 98', user='deploy', timeout=1}"
pgrep -u deploy sleep >/dev/null && fail "a timeout left a process behind"
echo "  timeout ok"
