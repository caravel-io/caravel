#!/usr/bin/env bash
# Build release archives (and Linux packages) into dist/. The server is only for Linux, and only in
# packages, as it needs a user and a service.
#
#   scripts/package.sh            the Linux targets, or on a Mac the macOS one
#   scripts/package.sh TARGET...  only these
#
# Linux targets need cargo-zigbuild, zig (pip install cargo-zigbuild ziglang) and nfpm;
# the binaries run on glibc 2.28 and newer. macOS targets must be built on a Mac, with
# the Xcode command line tools. Both need the rustup targets.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target_dir=${CARGO_TARGET_DIR:-$repo/target}

targets=("$@")
if [ ${#targets[@]} -eq 0 ]; then
  if [ "$(uname -s)" = Darwin ]; then
    targets=(aarch64-apple-darwin)
  else
    targets=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu)
  fi
fi

sha() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi
}

mkdir -p dist
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Pages for man, and completions for shells. They are the same for every target, so this computer makes them with a build for itself.
export SHARE=$work/share
cargo run --locked --quiet --example genshare -- "$SHARE/caravel"
cargo run --locked --quiet --package caravel-server --example genshare_server -- "$SHARE/caravel-server"
gzip -9nr "$SHARE"/*/man

for target in "${targets[@]}"; do
  case $target in
    x86_64-unknown-linux-gnu) name=linux-x86_64 arch=amd64 glibc=.2.28 ;;
    aarch64-unknown-linux-gnu) name=linux-aarch64 arch=arm64 glibc=.2.28 ;;
    aarch64-apple-darwin) name=macos-aarch64 arch="" glibc="" ;;
    *) echo "unknown target $target" >&2; exit 2 ;;
  esac
  echo "== $name"
  if [ -n "$arch" ]; then
    cargo zigbuild --release --locked --workspace --target "$target$glibc"
  else
    cargo build --release --locked --package caravel --target "$target"
  fi
  binary=$target_dir/$target/release/caravel

  staging=$work/$name
  mkdir "$staging"
  cp "$binary" LICENSE "$staging/"
  cp -R "$SHARE/caravel" "$staging/share"
  # No version in the name, so ".../releases/latest/download/<name>" stays valid.
  # COPYFILE_DISABLE stops macOS tar adding "._" metadata files.
  COPYFILE_DISABLE=1 tar -C "$staging" -czf "dist/caravel-$name.tar.gz" caravel LICENSE share
  (cd dist && sha "caravel-$name.tar.gz" >"caravel-$name.tar.gz.sha256")

  if [ -n "$arch" ]; then
    for format in deb rpm; do
      for config in packaging/nfpm.yaml packaging/server/nfpm.yaml; do
        ARCH=$arch VERSION=$version BINARY=$binary SERVER_BINARY=$binary-server \
          nfpm package --config "$config" --packager "$format" --target dist/
      done
    done
  fi
done
ls -l dist
