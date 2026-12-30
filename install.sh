#!/bin/sh
# Install the latest caravel release:
#
#   curl -fsSL https://raw.githubusercontent.com/caravel-io/caravel/main/install.sh | sh
#
# CARAVEL_VERSION=0.5.0    install that version instead of the latest
# CARAVEL_INSTALL_DIR=dir  default: /usr/local/bin if writable, else ~/.local/bin
set -eu

# Everything is inside a function so a truncated download does nothing.
main() {
  repo=caravel-io/caravel
  case $(uname -s) in
    Linux) os=linux ;;
    Darwin) fail "there are no builds for Macs for now; build it from source, or use it in a Linux container" ;;
    *) fail "unsupported operating system: $(uname -s)" ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) fail "unsupported architecture: $(uname -m)" ;;
  esac
  name=caravel-$os-$arch.tar.gz

  if [ -n "${CARAVEL_VERSION:-}" ]; then
    base=https://github.com/$repo/releases/download/v$CARAVEL_VERSION
  else
    base=https://github.com/$repo/releases/latest/download
  fi
  base=${CARAVEL_DOWNLOAD_URL:-$base}

  dir=${CARAVEL_INSTALL_DIR:-}
  if [ -z "$dir" ]; then
    if [ -w /usr/local/bin ]; then dir=/usr/local/bin; else dir=$HOME/.local/bin; fi
  fi

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  curl -fsSL -o "$tmp/$name" "$base/$name" || fail "could not download $base/$name"
  curl -fsSL -o "$tmp/$name.sha256" "$base/$name.sha256" || fail "could not download the checksum"
  if command -v sha256sum >/dev/null; then
    (cd "$tmp" && sha256sum -c "$name.sha256" >/dev/null) || fail "checksum mismatch"
  else
    (cd "$tmp" && shasum -a 256 -c "$name.sha256" >/dev/null) || fail "checksum mismatch"
  fi
  tar -xzf "$tmp/$name" -C "$tmp"
  mkdir -p "$dir"
  install -m 0755 "$tmp/caravel" "$dir/caravel"
  # Pages for man and completions for shells, where these look for programs in a folder that is called bin. Versions before 0.8.0
  # have none.
  case $dir in
    */bin)
      if [ -d "$tmp/share" ]; then
        share=${dir%bin}share
        # One by one, as folders that are there keep their owner and mode so.
        (cd "$tmp/share" && find . -type f) | while read -r file; do
          mkdir -p "$share/$(dirname "$file")" && install -m 0644 "$tmp/share/$file" "$share/$file" ||
            fail "could not write to $share"
        done
      fi
      ;;
  esac
  echo "installed $("$dir/caravel" --version) to $dir/caravel"
  case :$PATH: in
    *:"$dir":*) ;;
    *) echo "add $dir to your PATH" ;;
  esac
}

fail() {
  echo "caravel install: $*" >&2
  exit 1
}

main
