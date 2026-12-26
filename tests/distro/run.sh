#!/usr/bin/env bash
# Exercise Package and Service for real, in throwaway systemd containers.
# Runs both distributions, or those named: `run.sh debian`. Needs Docker. The containers run privileged so that systemd can start.
# Behind a proxy: set the usual *_PROXY variables, and EXTRA_CA_FILE if it inspects TLS.
set -euo pipefail

repo=$(cd "$(dirname "$0")/../.." && pwd)
extra_ca=""
[ -n "${EXTRA_CA_FILE:-}" ] && extra_ca=$(cat "$EXTRA_CA_FILE")
proxy=()
for v in http_proxy https_proxy HTTP_PROXY HTTPS_PROXY; do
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

[ $# -gt 0 ] || set -- debian rocky
for distro in "$@"; do
  echo "=== $distro"
  docker build -q --network host ${build_proxy[@]+"${build_proxy[@]}"} --build-arg EXTRA_CA="$extra_ca" \
    -f "$repo/tests/distro/Dockerfile" --target "$distro" -t "caravel-test-$distro" "$repo"
  name="caravel-test-$distro-$$"
  docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run --tmpfs /run/lock \
    ${proxy[@]+"${proxy[@]}"} -v "$repo/examples:/examples:ro" -v "$repo/tests/distro:/t:ro" \
    "caravel-test-$distro" >/dev/null
  sleep 4
  x() { docker exec ${proxy[@]+"${proxy[@]}"} "$name" "$@"; }
  [ "$distro" = debian ] && x apt-get update -q >/dev/null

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
  x /t/exec.sh
  x /t/files.sh
  x /t/accounts.sh
  x /t/services.sh
  x /t/packages.sh

  docker rm -f "$name" >/dev/null
  name=""
done
echo "OK"
