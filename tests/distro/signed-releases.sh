#!/usr/bin/env bash
# signed-releases.sh TO: releases of Caravel for upgrade.sh, signed with the key for tests. Runs while the image is built, in /src.
#
#   now      this version, with the real program
#   9.9.8    does not work on any host
#   9.9.9    works, as far as a script can
#   changed  9.9.7, whose package was changed after signing
set -euo pipefail
to=$1
mkdir -p "$to"
release() { # FOLDER VERSION PROGRAM
  local dir=$to/$1 format
  mkdir "$dir"
  for format in deb rpm; do
    VERSION=$2 BINARY=$3 nfpm package --config packaging/nfpm.yaml --packager $format --target "$dir/" >/dev/null
  done
  (cd "$dir" && { echo "# caravel $2"; sha256sum -- *; } >/tmp/SHA256SUMS && mv /tmp/SHA256SUMS .)
  minisign -S -s test.key -m "$dir/SHA256SUMS" -t "caravel $2" >/dev/null
}
script() { # VERSION READY
  cat <<EOF
#!/bin/sh
case "\$*" in
  --version) echo "caravel $1" ;;
  "agent ready"*) $2 ;;
  "agent run"*) echo "$1 runs" >>/tmp/upgraded; exec sleep infinity ;;
esac
EOF
}
release now "$VERSION" /src/caravel
script 9.9.9 'echo "caravel 9.9.9"' >/src/works
release 9.9.9 9.9.9 /src/works
script 9.9.8 'echo "this needs a newer kernel" >&2; exit 1' >/src/broken
release 9.9.8 9.9.8 /src/broken
release changed 9.9.7 /src/works
for file in "$to"/changed/*.deb "$to"/changed/*.rpm; do echo x >>"$file"; done
