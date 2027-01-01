#!/usr/bin/env bash
# From a private repository to the hosts, by hand: no CI, no release, and hosts that cannot reach the repository.
# This computer is that of a person, with Rust and both musl targets. A container is the server, and another one is
# a host, whose agent applies the project. Run tests/distro/run.sh with both images first, as it makes them.
#
#   tests/distro/publish.sh CARAVEL [IMAGE-OF-SERVER] [IMAGE-OF-HOST]
#
# CARAVEL is a `caravel` for this computer, of the same code.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
caravel=$(realpath "$1")
images=("${2:-debian:13}" "${3:-rockylinux:8}")
work=$(mktemp -d)
names=()
cleanup() {
  [ ${#names[@]} = 0 ] || docker rm -f "${names[@]}" >/dev/null
  rm -rf "$work"
}
trap cleanup EXIT
fail() {
  echo "FAIL: $*" >&2
  [ ${#names[@]} -lt 2 ] || docker exec "${names[1]}" journalctl -u caravel-agent --no-pager -n 30 >&2 || true
  exit 1
}
says() {
  local want=$1 out
  shift
  out=$("$@" 2>&1) || true
  sed 's/^/    /' <<<"$out"
  # What failed is in the same line as "0 changed".
  case $want in *changed*) ! grep -q "^failed: " <<<"$out" || fail "failed: $*" ;; esac
  grep -qF -- "$want" <<<"$out" || fail "expected '$want' from: $*"
}
for i in 0 1; do
  name=caravel-publish-$i-$$
  docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run --tmpfs /run/lock \
    -v "$repo/tests/distro:/t:ro" "caravel-test-$(tr /: -- <<<"${images[$i]}")" >/dev/null
  names+=("$name")
done
server() { docker exec "${names[0]}" "$@"; }
host() { docker exec "${names[1]}" "$@"; }
for name in "${names[@]}"; do
  for _ in $(seq 60); do
    case "$(docker exec "$name" systemctl is-system-running 2>/dev/null || true)" in running | degraded) break ;; esac
    sleep 1
  done
done
address=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "${names[0]}")
export no_proxy=$address NO_PROXY=$address

echo "== The server, and a host that joins"
server sh -c 'if command -v dpkg >/dev/null; then dpkg -i /packages/*.deb; else rpm -U /packages/*.rpm; fi' >/dev/null
says "is running" server caravel-server init "$address"
server caravel-server psk show | docker exec -i -e no_proxy="$address" "${names[1]}" \
  caravel agent enroll "$address" --name web1 --psk-file -

echo "== A person: a token in its usual place, and two private repositories"
# Rust keeps its things in the real home folder.
export RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup} CARGO_HOME=${CARGO_HOME:-$HOME/.cargo}
export HOME=$work/home
mkdir -p "$HOME/.config/caravel" "$HOME/bin"
# The git hook of the module runs `caravel` too.
ln -s "$caravel" "$HOME/bin/caravel"
export PATH=$HOME/bin:$PATH
(umask 077 && server caravel-server tokens add blackbeard-laptop --publish 'note,hello' 2>/dev/null >"$HOME/.config/caravel/token")
git config --global user.name blackbeard
git config --global user.email blackbeard@example.org
git config --global init.defaultBranch main
git config --global advice.detachedHead false

mkdir "$work/hello" && cd "$work/hello"
git init -q
caravel init --module hello --yes >/dev/null
caravel module new-resource Greeting >/dev/null
says "Greeting" caravel module build
git add . && git commit -qm "Add Greeting"
git init -q --bare "$work/private/hello.git"
git remote add origin "$work/private/hello.git" && git push -q origin main
says "published hello v1.0.0 on $address" caravel module publish --server "$address" --tag v1.0.0
[ "$(git -C "$work/private/hello.git" rev-parse v1.0.0)" = "$(git rev-parse HEAD)" ] || fail "the repository did not get the tag"

mkdir "$work/note" && cd "$work/note"
git init -q
caravel init --module note --yes >/dev/null
caravel module new-resource Banner --rust >/dev/null
# The devkit of this code, and not the one on crates.io.
printf '\n[patch.crates-io]\ncaravel-devkit = { path = "%s" }\n' "$repo/devkit" >>Cargo.toml
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$work/target}
says "built" caravel module build
git add . && git commit -qm "Add Banner"
git init -q --bare "$work/private/note.git"
git remote add origin "$work/private/note.git" && git push -q origin main
[ -z "$(git ls-files | grep linux-)" ] || fail "a program is in git"
# The next ones without --server.
printf '\n[server]\nhost = "%s"\n' "$address" >>Caravel.toml
git commit -qam "Name the server" && git push -q origin main
says "pushed the tag v1.0.0 to origin" caravel module publish --tag v1.0.0
says "unchanged: note v1.0.0 on $address" caravel module publish --tag v1.0.0
says "unchanged: the tag v1.0.0 on origin" caravel module publish --tag v1.0.0

echo "== The project"
mkdir "$work/project" && cd "$work/project"
caravel init --bare . >/dev/null
says "caravel.hello.Greeting" caravel module add hello --server "$address" --tag v1.0.0
says "linux-x86_64" caravel module add note --server "$address" --tag v1.0.0
cat Caravel.toml Caravel.lock | sed 's/^/    /'
cat >init.cvl <<'MANIFEST'
caravel.hello.Greeting{
  name = "publish-greeting",
}
caravel.note.Banner{
  path = "/tmp/publish-banner",
  greeting = "ahoy",
}
MANIFEST
says "no mistakes" caravel lint
docker cp -q "$work/project" "${names[1]}:/opt/project"
host chown -R root:root /opt/project

echo "== The host, whose agent does the rest"
host sh -c 'command -v git' >/dev/null && echo "    (this image has git)" || echo "    (no git here, and none needed)"
host test ! -e "$work" || fail "the host sees the repositories"
host caravel config set manifest /opt/project/init.cvl >/dev/null
says "changed" host caravel agent once
host cat /tmp/publish-greeting.txt /tmp/publish-banner | sed 's/^/    /'
says "0 changed" host caravel agent once
says "last downloaded" server caravel-server modules show note
says "web1 downloads note v1.0.0, code" server journalctl -u caravel-server --no-pager
says "1 joined" server sh -c 'caravel-server hosts | grep -c "^web1" | sed "s/$/ joined/"'

# With the server gone, it goes on.
server systemctl stop caravel-server
says "0 changed" host caravel agent once
echo "OK"
