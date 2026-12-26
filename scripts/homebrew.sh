#!/usr/bin/env bash
# Print a Homebrew formula for a released version, using the checksums in dist/.
# For the tap repository, once releases are publicly downloadable.
#
#   scripts/homebrew.sh 0.1.0 > caravel.rb
set -euo pipefail

version=${1:?usage: $0 VERSION}
dist=$(cd "$(dirname "$0")/.." && pwd)/dist
repo=${CARAVEL_REPO:-caravel-io/caravel}

asset() {
  local name=caravel-$1.tar.gz
  echo "      url \"https://github.com/$repo/releases/download/v$version/$name\""
  echo "      sha256 \"$(cut -d' ' -f1 "$dist/$name.sha256")\""
}

cat <<FORMULA
class Caravel < Formula
  desc "Configuration management with Rust resources and Luau manifests"
  homepage "https://github.com/$repo"
  version "$version"
  license "Apache-2.0"

  on_macos do
    on_arm do
$(asset macos-aarch64)
    end
    on_intel do
$(asset macos-x86_64)
    end
  end

  on_linux do
    on_arm do
$(asset linux-aarch64)
    end
    on_intel do
$(asset linux-x86_64)
    end
  end

  def install
    bin.install "caravel"
  end

  test do
    system bin/"caravel", "--version"
  end
end
FORMULA
