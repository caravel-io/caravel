#!/usr/bin/env bash
# Exercise the resources for real, in throwaway systemd containers. Needs Docker.
#
#   tests/distro/run.sh                         two versions of RHEL and two of Debian, before a release
#   tests/distro/run.sh all                     every supported distribution
#   tests/distro/run.sh newest                  the newest of each family, while working
#   tests/distro/run.sh rockylinux:8 debian:12  only these images
#
# Several images run JOBS at a time (default 4), showing the output of those that fail.
# CARAVEL_BIN_DIR=<dir> tests the `caravel` and `caravel-server` in that directory instead of
# building them.
# The containers run privileged so that systemd can start.
# Behind a proxy: set the usual *_PROXY variables, and EXTRA_CA_FILE if it inspects TLS.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
extra_ca=""
[ -n "${EXTRA_CA_FILE:-}" ] && extra_ca=$(cat "$EXTRA_CA_FILE")
proxy=()
for v in http_proxy https_proxy no_proxy HTTP_PROXY HTTPS_PROXY NO_PROXY; do
  [ -n "${!v:-}" ] && proxy+=(-e "$v")
done
build_proxy=()
for ((i = 1; i < ${#proxy[@]}; i += 2)); do build_proxy+=(--build-arg "${proxy[$i]}"); done

fail() { echo "FAIL: $*" >&2; exit 1; }
# Apply a manifest and require a given text in the summary.
expect() {
  local want=$1 out
  shift
  out=$(x caravel apply "$@") || { echo "$out"; fail "apply $*"; }
  echo "$out"
  grep -q -- "$want" <<<"$out" || fail "expected '$want' from apply $*"
}

name=""
trap '[ -n "$name" ] && docker rm -f "$name" >/dev/null' EXIT

[ "$*" != newest ] || set -- rockylinux/rockylinux:10 debian:13 ubuntu:26.04
# The oldest versions here are the oldest we support. The four that are the default are listed in .github/workflows/release.yml too.
[ "$*" != all ] || set -- rockylinux:8 rockylinux:9 rockylinux/rockylinux:10 \
  debian:12 debian:13 ubuntu:22.04 ubuntu:24.04 ubuntu:26.04
[ $# -gt 0 ] || set -- rockylinux:8 rockylinux/rockylinux:10 debian:12 debian:13

build() { # TARGET [ARGS...]
  local target=$1
  shift
  [ -z "${CARAVEL_BIN_DIR:-}" ] || set -- --build-context "binary=$CARAVEL_BIN_DIR" "$@"
  docker build -q --network host ${build_proxy[@]+"${build_proxy[@]}"} --build-arg EXTRA_CA="$extra_ca" \
    -f "$repo/tests/distro/Dockerfile" --target "$target" "$@" "$repo"
}

if [ $# -gt 1 ]; then
  [ -n "${CARAVEL_BIN_DIR:-}" ] || build binary >/dev/null # once, not in each job
  logs=$(mktemp -d)
  trap 'rm -rf "$logs"' EXIT
  export logs
  printf '%s\n' "$@" | xargs -P "${JOBS:-4}" -I{} bash -c '
    log=$logs/$(tr /: -- <<<"$2")
    if "$1" "$2" >"$log" 2>&1; then echo "ok    $2"; else
      { echo "FAIL  $2"; { grep -a -B 15 "^FAIL" "$log" || tail -n 40 "$log"; } | sed "s/^/      /"; } >"$log.out"
      cat "$log.out"
      exit 1
    fi' _ "$0" {} || fail "see above"
  echo "OK"
  exit
fi

image=$1
case $image in
  *debian* | *ubuntu*) family=debian arg=DEBIAN ;;
  *) family=rocky arg=ROCKY ;;
esac
tag=caravel-test-$(tr /: -- <<<"$image")
echo "=== $image"
build "$family" --build-arg "$arg=$image" -t "$tag"
name="$tag-$$"
docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run --tmpfs /run/lock \
  ${proxy[@]+"${proxy[@]}"} -v "$repo/examples:/examples:ro" -v "$repo/tests/distro:/t:ro" \
  "$tag" >/dev/null
x() { docker exec ${proxy[@]+"${proxy[@]}"} "$name" "$@"; }
for ((i = 0; ; i++)); do
  # "degraded" is normal: some units cannot run in a container.
  case "$(x systemctl is-system-running 2>/dev/null || true)" in running | degraded) break ;; esac
  [ "$i" -lt 60 ] || fail "systemd did not start"
  sleep 1
done

# Debian upgrades itself at a random time after 6:00 UTC, and nothing else can install a package meanwhile.
[ $family != debian ] || x systemctl mask --quiet --now apt-daily.timer apt-daily-upgrade.timer apt-daily.service apt-daily-upgrade.service

# There is no package index yet.
expect "3 would change" /examples/nginx.cvl --check
expect "3 changed" /examples/nginx.cvl
expect "3 unchanged, 0 changed" /examples/nginx.cvl
x systemctl is-active nginx
x systemctl is-enabled nginx
# A template that reloads nginx when its text changes, and only then.
# docker exec may leave umask 0, and Caravel skips facts that others can write.
x sh -c 'umask 022 && mkdir -p /etc/caravel/facts.d && echo "port: 8090" > /etc/caravel/facts.d/port.yaml'
expect "2 changed" /t/template.cvl
expect "0 changed" /t/template.cvl
x sh -c 'echo "port: 8091" > /etc/caravel/facts.d/port.yaml'
expect "2 changed" /t/template.cvl
x bash -c 'exec 3<>/dev/tcp/127.0.0.1/8091; printf "GET / HTTP/1.0\r\n\r\n" >&3; grep -q "from a template" <&3' ||
  fail "nginx was not reloaded with the templated port"
expect "1 changed" /t/lifecycle.cvl
x systemctl is-active nginx && fail "nginx should be stopped"
expect "1 changed" /t/remove.cvl
expect "0 changed" /t/remove.cvl
failed=()
# In this order. One that fails does not keep the others from running.
for test in exec files handles history reports accounts keys services timers cron mounts \
  sysctls selinux archives releases gitrepos packages repos agent server commands upgrade; do
  x "/t/$test.sh" || { echo "FAIL: $test"; failed+=("$test"); }
done
# Odd values, failures halfway and what were bugs once, by resource.
for test in "$repo"/tests/distro/edge/*.sh; do
  echo "--- $(basename "$test")"
  x "/t/edge/$(basename "$test")" || { echo "FAIL: edge/$(basename "$test" .sh)"; failed+=("edge/$(basename "$test" .sh)"); }
done
[ ${#failed[@]} -eq 0 ] || fail "these tests: ${failed[*]}"

echo "OK"
