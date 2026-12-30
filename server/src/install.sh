#!/bin/sh
# Install Caravel from a caravel-server, and join it. The server fills in what is between @ signs when a host asks for this. Run it with
#
#   curl -fsSk https://HOST:PORT/install | sudo sh -s -- [--psk-file FILE] [--version VERSION] [--name NAME]
#
# --psk-file FILE    a file with the pre-shared key of the server. Without it, an admin has to approve this host on the server
# --version VERSION  install this version instead of the newest one that the server has
# --name NAME        what to call this host, instead of its own name
set -eu

# Everything is inside a function, so a truncated download does nothing.
main() {
  host='@HOST@' port='@PORT@' fingerprint='@FINGERPRINT@' psk="" version="" name=""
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
  [ -z "$psk" ] || [ -r "$psk" ] || fail "cannot read $psk"
  command -v curl >/dev/null || fail "this needs curl"
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  cat >"$tmp/ca.pem" <<'CERTIFICATE'
@CERTIFICATE@
CERTIFICATE

  if installed=$(command -v caravel) && { [ -z "$version" ] || [ "$(caravel --version)" = "caravel $version" ]; }; then
    echo "$(caravel --version) is installed already, as $installed"
  else
    install_package </dev/null
  fi

  set -- "$host" --port "$port" --fingerprint "$fingerprint"
  [ -z "$psk" ] || set -- "$@" --psk-file "$psk"
  [ -z "$name" ] || set -- "$@" --name "$name"
  caravel agent enroll "$@" </dev/null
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
  get "$base/$version/SHA256SUMS" -o "$tmp/SHA256SUMS" || fail "could not get version $version from the server"
  # The list has other files too, and names in it are plain.
  awk -v name="$package" '$2 == name' "$tmp/SHA256SUMS" >"$tmp/wanted"
  [ -s "$tmp/wanted" ] || fail "version $version has no $package"
  get "$base/$version/$package" -o "$tmp/$package" || fail "could not get $package from the server"
  (cd "$tmp" && sha256sum -c wanted >/dev/null) || fail "$package is damaged"
  tries=0
  until put_in; do
    # Another program installs something, such as the daily upgrade of the system. It gets two minutes.
    if [ $tries -lt 120 ] && grep -qE "lock was locked by|can't create transaction lock" "$tmp/log"; then
      [ $tries != 0 ] || echo "waiting for another program that installs packages"
      tries=$((tries + 1))
      sleep 1
    else
      cat "$tmp/log" >&2
      fail "could not install $package"
    fi
  done
  hash -r
  echo "installed $(caravel --version)"
}

put_in() {
  case $package in
    *.deb) dpkg -i "$tmp/$package" >"$tmp/log" 2>&1 ;;
    *.rpm) rpm -U --oldpackage "$tmp/$package" >"$tmp/log" 2>&1 ;;
  esac
}

# Only the CA of this server counts, and no other that the system trusts.
get() {
  curl --noproxy '*' --proto '=https' --cacert "$tmp/ca.pem" --capath "$tmp" -fsS "$@"
}

fail() {
  echo "caravel install: $*" >&2
  exit 1
}

main "$@"
