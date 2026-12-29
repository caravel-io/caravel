#!/usr/bin/env bash
# Try the samples in a throwaway systemd container.
#
#   samples/docker.sh [debian|rocky]         shell in the container
#   samples/docker.sh [debian|rocky] --all   apply every sample with a number twice, then exit
#
# The samples are mounted live, so edits on your machine show up immediately.
# The container runs privileged so that systemd can start, and is removed on exit.
# Behind a proxy: set the usual *_PROXY variables, and EXTRA_CA_FILE if it inspects TLS.
set -euo pipefail

distro=${1:-debian}
mode=${2:-shell}
case $distro in debian | rocky) ;; *) echo "usage: $0 [debian|rocky] [--all]" >&2; exit 2 ;; esac

repo=$(cd "$(dirname "$0")/.." && pwd)
extra_ca=""
[ -n "${EXTRA_CA_FILE:-}" ] && extra_ca=$(cat "$EXTRA_CA_FILE")
proxy=()
build_proxy=()
for v in http_proxy https_proxy HTTP_PROXY HTTPS_PROXY; do
  if [ -n "${!v:-}" ]; then
    proxy+=(-e "$v")
    build_proxy+=(--build-arg "$v")
  fi
done

docker build -q --network host ${build_proxy[@]+"${build_proxy[@]}"} --build-arg EXTRA_CA="$extra_ca" \
  -f "$repo/tests/distro/Dockerfile" --target "$distro" -t "caravel-test-$distro" "$repo" >/dev/null

name="caravel-samples-$distro-$$"
trap 'docker rm -f "$name" >/dev/null 2>&1' EXIT
docker run -d --name "$name" --hostname "caravel-$distro" --privileged --cgroupns=private \
  --tmpfs /run --tmpfs /run/lock ${proxy[@]+"${proxy[@]}"} \
  -v "$repo/samples:/samples:ro" "caravel-test-$distro" >/dev/null
sleep 3

if [ "$mode" = "--all" ]; then
  docker exec ${proxy[@]+"${proxy[@]}"} "$name" bash -c '
    set -e
    for f in /samples/[0-9]*.cvl /samples/[0-9]*/; do
      for run in first second; do
        echo "=== $f ($run run)"
        caravel apply "$f"
      done
    done'
else
  cat <<MSG
In the container ($distro):
  caravel apply /samples/06_web_server.cvl --check --diff
  caravel apply /samples/06_web_server.cvl
  systemctl status nginx
Type 'exit' to throw the container away.
MSG
  docker exec -it ${proxy[@]+"${proxy[@]}"} -w /samples "$name" \
    bash -c 'umask 022 && exec bash' # docker exec may leave umask 0
fi
