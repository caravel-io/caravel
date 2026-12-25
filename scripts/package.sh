#!/usr/bin/env bash
# Build release archives (and Linux packages) into dist/.
#
#   scripts/package.sh            all targets
#   scripts/package.sh TARGET...  only these
#
# Needs: cargo-zigbuild and zig (pip install cargo-zigbuild ziglang), nfpm, the rustup
# targets being built, and ../fact-rs. The Linux binaries run on glibc 2.28 and newer.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target_dir=${CARGO_TARGET_DIR:-$repo/target}

targets=("$@")
[ ${#targets[@]} -gt 0 ] || targets=(
  x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu
  x86_64-apple-darwin aarch64-apple-darwin
)

sha() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi
}

mkdir -p dist
for target in "${targets[@]}"; do
  case $target in
    x86_64-unknown-linux-gnu) name=linux-x86_64 arch=amd64 glibc=.2.28 ;;
    aarch64-unknown-linux-gnu) name=linux-aarch64 arch=arm64 glibc=.2.28 ;;
    x86_64-apple-darwin) name=macos-x86_64 arch="" glibc="" ;;
    aarch64-apple-darwin) name=macos-aarch64 arch="" glibc="" ;;
    *) echo "unknown target $target" >&2; exit 2 ;;
  esac
  echo "== $name"
  cargo zigbuild --release --locked --target "$target$glibc"
  binary=$target_dir/$target/release/caravel

  staging=$(mktemp -d)
  cp "$binary" LICENSE "$staging/"
  # No version in the name, so ".../releases/latest/download/<name>" stays valid.
  tar -C "$staging" -czf "dist/caravel-$name.tar.gz" caravel LICENSE
  rm -rf "$staging"
  (cd dist && sha "caravel-$name.tar.gz" >"caravel-$name.tar.gz.sha256")

  if [ -n "$arch" ]; then
    for format in deb rpm; do
      ARCH=$arch VERSION=$version BINARY=$binary \
        nfpm package --config packaging/nfpm.yaml --packager "$format" --target dist/
    done
  fi
done
ls -l dist
