#!/usr/bin/env bash
# Runs inside a test container: code that would keep `caravel validate` busy without end, as in a pull request.
set -euo pipefail
. "${BASH_SOURCE%/*}/../lib.sh"
rm -rf /tmp/limits && mkdir /tmp/limits && cd /tmp/limits
echo 'while true do end' >loop.cvl
# This is one call, which Lua cannot interrupt.
echo 'local s = string.rep("a", 1e6) print(s:find(string.rep("a*", 30) .. "b"))' >find.cvl
echo 'local t = {} while true do t[#t+1] = string.rep("x", 1e6) .. #t end' >memory.cvl
echo 'local s = string.rep("x", 1e8) caravel.core.File{ path = "/tmp/limits/f", content = s }' >large.cvl
refused() { # FILE WHY
  local out r=0 start=$SECONDS
  out=$(timeout 60 caravel validate "$1.cvl" 2>&1) || r=$?
  [ $r = 1 ] || fail "$1: exit $r: $out"
  grep -qF -- "$2" <<<"$out" || fail "$1: expected '$2': $out"
  echo "  $1 ends after $((SECONDS - start)) s ok"
}
pids=()
refused loop "loop.cvl takes more than 30 s" & pids+=($!)
refused find "find.cvl takes more than 30 s" & pids+=($!)
refused memory "not enough memory" & pids+=($!)
for pid in "${pids[@]}"; do wait "$pid" || exit 1; done
caravel validate large.cvl >/dev/null || fail "refused a file of 100 MB"
rm -rf /tmp/limits
