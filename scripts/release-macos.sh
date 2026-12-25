#!/usr/bin/env bash
# Add the macOS builds to a release that CI has already created from a tag.
# Run on a Mac, with the tag checked out.
#
#   scripts/release-macos.sh v0.1.0
#
# Needs: the Xcode command line tools, gh (logged in), ../fact-rs, and
# rustup target add x86_64-apple-darwin aarch64-apple-darwin
set -euo pipefail

tag=${1:?usage: $0 TAG}
cd "$(dirname "$0")/.."
fail() { echo "release-macos: $*" >&2; exit 1; }

[ "$(uname -s)" = Darwin ] || fail "run this on a Mac"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[ "$tag" = "v$version" ] || fail "$tag does not match version $version in Cargo.toml"
[ "$(git rev-parse HEAD)" = "$(git rev-parse "$tag^{commit}")" ] || fail "check out $tag first"
[ -z "$(git status --porcelain)" ] || fail "the working tree has uncommitted changes"
gh release view "$tag" >/dev/null || fail "no release $tag yet; wait for CI to create it"

# Test what is about to be shipped.
cargo test --locked
rm -rf dist
scripts/package.sh x86_64-apple-darwin aarch64-apple-darwin
gh release upload "$tag" dist/caravel-macos-* --clobber

# Fetch the Linux checksums too, so scripts/homebrew.sh has all four.
gh release download "$tag" --dir dist --pattern 'caravel-linux-*.sha256'
echo "added macOS builds to $tag"
