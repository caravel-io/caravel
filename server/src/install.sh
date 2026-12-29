#!/bin/sh
# Install Caravel from a caravel-server, and join it. `caravel-server install-command` prints the command that gets this script and runs it:
#
#   sh install.sh HOST PORT [--psk-file FILE] [--version VERSION] [--name NAME]
#
# --psk-file FILE    a file with the pre-shared key of the server, or - to read it from standard input. Without it, an admin has to
#                    approve this host on the server
# --version VERSION  install this version instead of the newest one that the server has
# --name NAME        what to call this host, instead of its own name
#
# The certificate of the server's CA is beside this script, as ca.der and ca.pem. The command compared it with its hash.
set -eu

# Everything is inside a function, so a truncated download does nothing.
main() {
  [ $# -ge 2 ] || fail "usage: install.sh HOST PORT [--psk-file FILE] [--version VERSION] [--name NAME]"
  host=$1 port=$2 psk="" version="" name=""
  shift 2
  while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || fail "$1 needs a value"
    case $1 in
      --psk-file) psk=$2 ;;
      --version) version=$2 ;;
      --name) name=$2 ;;
      *) fail "unknown option $1" ;;
    esac
    shift 2
  done
  [ "$(id -u)" = 0 ] || fail "this needs root; use sudo"
  [ -z "$psk" ] || [ "$psk" = - ] || [ -r "$psk" ] || fail "cannot read $psk"
  dir=$(dirname "$0")
  [ -s "$dir/ca.der" ] && [ -s "$dir/ca.pem" ] || fail "the certificate of the server is not beside this script"
  fingerprint=$(sha256sum "$dir/ca.der" | cut -c1-32)

  if installed=$(command -v caravel) && { [ -z "$version" ] || [ "$(caravel --version)" = "caravel $version" ]; }; then
    echo "$(caravel --version) is installed already, as $installed"
  else
    install_package </dev/null
  fi

  set -- "$host" --port "$port" --fingerprint "$fingerprint"
  [ -z "$psk" ] || set -- "$@" --psk-file "$psk"
  [ -z "$name" ] || set -- "$@" --name "$name"
  caravel agent enroll "$@"
}

install_package() {
  case $host in
    *:*) base="https://[$host]:$port/v1/releases" ;;
    *) base=https://$host:$port/v1/releases ;;
  esac
  [ -n "$version" ] || version=$(get "$base/newest") || fail "the server has no version of Caravel to install"
  case $version in
    *[!0-9.]* | "") fail "a version is three numbers, such as 0.5.0" ;;
  esac
  machine=$(uname -m)
  if command -v dpkg >/dev/null; then
    case $machine in
      x86_64) package=caravel_$version-1_amd64.deb ;;
      aarch64) package=caravel_$version-1_arm64.deb ;;
      *) fail "there are no packages for $machine" ;;
    esac
  elif command -v rpm >/dev/null; then
    package=caravel-$version-1.$machine.rpm
  else
    fail "this system has neither dpkg nor rpm"
  fi
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  get "$base/$version/SHA256SUMS" -o "$tmp/SHA256SUMS" || fail "could not get version $version from the server"
  # The list has other files too, and names in it are plain.
  awk -v name="$package" '$2 == name' "$tmp/SHA256SUMS" >"$tmp/wanted"
  [ -s "$tmp/wanted" ] || fail "version $version has no $package"
  get "$base/$version/$package" -o "$tmp/$package" || fail "could not get $package from the server"
  (cd "$tmp" && sha256sum -c wanted >/dev/null) || fail "$package is damaged"
  case $package in
    *.deb) dpkg -i "$tmp/$package" >"$tmp/log" 2>&1 ;;
    *.rpm) rpm -U --oldpackage "$tmp/$package" >"$tmp/log" 2>&1 ;;
  esac || {
    cat "$tmp/log" >&2
    fail "could not install $package"
  }
  hash -r
  echo "installed $(caravel --version)"
}

# Only the CA of this server counts, and no other that the system trusts.
get() {
  curl --noproxy '*' --proto '=https' --cacert "$dir/ca.pem" --capath "$dir" -fsS "$@"
}

fail() {
  echo "caravel install: $*" >&2
  exit 1
}

main "$@"
