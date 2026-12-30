#!/usr/bin/env bash
# Tests `caravel module test` with real containers: tests/module_test.sh PROGRAM [IMAGE...]
# PROGRAM is caravel for this Linux. It needs Docker or Podman, and Rust with the musl target.
set -euo pipefail
caravel=$(realpath "$1"); shift
images=(); for image in "${@:-debian:13}"; do images+=(--image "$image"); done
count=$((${#images[@]} / 2)) # Each example runs on each image.
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
export XDG_CACHE_HOME=$work/cache
cd "$work"
# Containers of `module test`, and no others, as something else may run here too.
ours() { docker ps -a --format '{{.ID}} {{.Image}}' 2>/dev/null | grep caravel-module-test | sort || true; }
before=$(ours)
fail() { echo "FAIL: $*" >&2; exit 1; }
# says STATUS TEXT... -- ARGS: runs `caravel module test`, which must end with STATUS and print each TEXT.
says() {
  local wanted=$1 texts=() out got=0; shift
  while [ "$1" != -- ]; do texts+=("$1"); shift; done; shift
  out=$("$caravel" module test "$@" "${images[@]}" 2>&1) || got=$?
  [ "$got" = "$wanted" ] || fail "status $got instead of $wanted: $out"
  for text in "${texts[@]}"; do grep -qF -- "$text" <<<"$out" || fail "no '$text' in: $out"; done
}
new() { (cd "$1" && "$caravel" module new-resource "${@:2}" >/dev/null); }

mkdir project other
"$caravel" init --bare project >/dev/null

# One that works, one that changes something each time, and one that does not work.
new project web.Good
new project web.Again
sed -i 's|^  return { path|  caravel.core.Exec{\n    command = "date > /tmp/when",\n  }\n&|' project/modules/web/Again.cvl
new project web.Broken
sed -i 's|path  *= "/tmp/"|path = "/nowhere/"|' project/modules/web/Broken.cvl
cd project
says 1 "passed: web.Good on" "failed: web.Again on" "changed something again" "Exec date > /tmp/when" \
  "failed: web.Broken on" "parent directory /nowhere does not exist" -- web
rm modules/web/{Again,Broken}.cvl

# What the examples need first, and a mistake in that.
sed -i 's|path  *= "/tmp/"|path = "/srv/needed/"|' modules/web/Good.cvl
says 1 "parent directory /srv/needed does not exist" -- web
mkdir modules/web/tests
printf 'caravel.core.File{\n  path = "/srv/needed",\n  ensure = "directory",\n}\n' >modules/web/tests/setup.cvl
says 0 "passed: web.Good on" -- web
echo 'caravel.core.Nothing{}' >modules/web/tests/setup.cvl
says 1 "tests/setup.cvl does not work" -- web
rm -r modules/web/tests
sed -i 's|path = "/srv/needed/"|path = "/tmp/"|' modules/web/Good.cvl

# Modules that are elsewhere: beside the project, and in git.
git="git -c user.name=a -c user.email=a@example.org"
"$caravel" init --module remote ../remote >/dev/null
new ../remote Thing
(cd ../remote && $git init -q && git add . && $git commit -qm x && git tag v1)
"$caravel" module add "$work/remote" --tag v1 >/dev/null
"$caravel" init --module beside ../other/beside >/dev/null
new ../other/beside Thing
echo 'beside = { path = "../other/beside" }' >>Caravel.toml
sed -i 's|^  return { path|  caravel.remote.Thing{\n    name = "remote",\n  }\n  caravel.beside.Thing{\n    name = "beside",\n  }\n&|' modules/web/Good.cvl
says 0 "passed: web.Good on" -- web

# In the repository of a module, and in Rust.
"$caravel" init --module iron ../iron >/dev/null
cd ../iron
says 0 "no examples, so nothing was tested" --
"$caravel" module new-resource --rust Thing >/dev/null
if [ -n "${DEVKIT:-}" ]; then
  mkdir -p .cargo; printf '[patch.crates-io]\ncaravel-devkit.path = "%s"\n' "$DEVKIT" >.cargo/config.toml
fi
says 0 "iron has no tests in Rust" "passed: iron.Thing on" "$count of $count examples passed" --
# Its own tests come first, and stop the rest.
printf '\n#[test]\nfn adds_up() {\n    assert_eq!(1 + 1, 2);\n}\n' >>src/main.rs
says 0 "passed: 1 test in Rust" "passed: iron.Thing on" --
sed -i 's/assert_eq!(1 + 1, 2)/assert_eq!(1 + 1, 3)/' src/main.rs
says 1 "adds_up" "the tests in Rust failed, so the examples were not applied" --
sed -i 's/assert_eq!(1 + 1, 3)/assert_eq!(1 + 1, 2)/' src/main.rs

[ "$(ours)" = "$before" ] || fail "a container is left"
# Ctrl+C removes the one that is in use. A background job would ignore it without job control.
set -m
"$caravel" module test "${images[@]}" >/dev/null 2>&1 & pid=$!
for _ in $(seq 100); do [ "$(ours)" = "$before" ] || break; sleep 0.1; done
kill -INT $pid 2>/dev/null || fail "it was over too soon"
! wait $pid || fail "an interrupted test passed"
[ "$(ours)" = "$before" ] || fail "a container is left after an interrupt"
echo OK
