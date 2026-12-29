#!/usr/bin/env bash
# Sign a release and publish it. The workflow made a draft of it, which nobody else sees. See docs/dev/RELEASING.md.
#
#   scripts/sign-release.sh v0.5.0 ~/caravel.key
#
# Needs gh, signed in as someone who can publish releases, and minisign 2 or newer: brew install gh minisign
set -euo pipefail

repo=caravel-io/caravel
fail() { echo "sign-release: $*" >&2; exit 1; }
[ $# = 2 ] || fail "usage: scripts/sign-release.sh TAG KEY-FILE"
tag=$1 key=$2 version=${1#v}
[ -f "$key" ] || fail "there is no $key"
for program in gh minisign; do command -v $program >/dev/null || fail "this needs $program"; done
sha() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
cd "$(dirname "$0")/.."
keys=$PWD/protocol/release-keys.txt

[ "$(gh release view "$tag" --repo $repo --json isDraft --jq .isDraft)" = true ] || fail "$tag is no draft"
commit=$(gh api "repos/$repo/commits/$tag" --jq .sha)
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
echo "downloading $tag"
mkdir "$dir/files"
gh release download "$tag" --repo $repo --dir "$dir/files"
cd "$dir/files"
rm -f SHA256SUMS.minisig

# The list is about this version and this commit, and about every file, and no other.
[ "$(sed -n 1p SHA256SUMS)" = "# caravel $version" ] || fail "SHA256SUMS is of another version"
[ "$(sed -n 2p SHA256SUMS)" = "# commit $commit" ] || fail "SHA256SUMS is of another commit than the tag, $commit"
for file in *; do
  case $file in SHA256SUMS | *.sha256) continue ;; esac
  sha "$file"
done >../found
sed 1,2d SHA256SUMS | LC_ALL=C sort -k 2 >../listed
LC_ALL=C sort -k 2 ../found | diff - ../listed || fail "SHA256SUMS does not fit the files"
# GitHub notes which workflow built a file, from which tag.
echo "asking GitHub what built SHA256SUMS"
gh attestation verify SHA256SUMS --repo $repo --source-ref "refs/tags/$tag" \
  --signer-workflow "$repo/.github/workflows/release.yml" >/dev/null || fail "it was not built by the workflow for this tag"

cat ../listed
echo
echo "version $version, commit $commit"
gh api "repos/$repo/commits/$commit" --jq '"\(.commit.committer.date)  \(.commit.message | split("\n")[0])"'
printf 'Sign and publish this? [y/N] '
read -r answer
[ "$answer" = y ] || fail "nothing was signed"

# minisign 2 would name it .minisig2 otherwise.
minisign -S -s "$key" -m SHA256SUMS -x SHA256SUMS.minisig -t "caravel $version"
is_ours=""
while read -r line; do
  case $line in "" | "#"*) continue ;; esac
  if minisign -V -q -m SHA256SUMS -x SHA256SUMS.minisig -P "$line" 2>/dev/null; then is_ours=yes; fi
done <"$keys"
[ -n "$is_ours" ] || fail "this key is not in protocol/release-keys.txt, so no host would accept the release"

gh release upload "$tag" SHA256SUMS.minisig --repo $repo --clobber
gh release edit "$tag" --repo $repo --draft=false --latest
# The website shows the book of the latest release, and the image of the server has its package.
gh workflow run pages.yml --repo $repo
gh workflow run image.yml --repo $repo
echo "published $tag"
