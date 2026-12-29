#!/usr/bin/env bash
# Runs as root inside a test container: the reports of earlier runs, for root and for others.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
state=/tmp/reports-state
printf 'state_dir = "%s"\nmanifest = "/srv/reports/init.cvl"\n' $state >/tmp/reports.toml
caravel() { command caravel --config /tmp/reports.toml "$@"; }
rm -rf $state; mkdir -p /srv/reports
echo "caravel.core.File{path='/srv/reports/out', content='x'}" >/srv/reports/init.cvl
caravel apply /srv/reports/init.cvl >/dev/null
caravel agent once >/dev/null
caravel agent pause >/dev/null; rm /srv/reports/out
caravel agent once >/dev/null; caravel agent resume >/dev/null
caravel agent once --check >/dev/null
rm /srv/reports/init.cvl; ! caravel agent once >/dev/null 2>&1 || fail "applied nothing"
out=$(caravel reports)
[ "$(wc -l <<<"$out")" = 4 ] || fail "expected 4 runs: $out"
want="failed|1 would change|unchanged|1 changed"
got=$(sed -E 's/^\S+ \S+( UTC)?  \S+  (.*\S) +root  .*/\2/; s/ +$//' <<<"$out" | paste -sd'|')
[ "$got" = "$want" ] || fail "expected $want: $out"
id=$(sed -n 1p <<<"$out" | grep -oE ' [0-9a-f]{8} ' | tr -d ' ')
caravel reports "$id" | grep -q "there is no /srv/reports/init.cvl" || fail "does not say why"
[ -z "$(find $state/state/reports -perm /077)" ] || fail "others can read reports"
useradd -m rita
r=0; setpriv --reuid=rita --regid=rita --clear-groups env HOME=/home/rita caravel --config /tmp/reports.toml reports >/tmp/out 2>&1 || r=$?
[ $r != 0 ] && grep -q "Permission denied" /tmp/out || fail "rita reads the reports of root: $(cat /tmp/out)"
userdel -r rita 2>/dev/null; rm -rf /srv/reports $state
echo "  reports ok"
