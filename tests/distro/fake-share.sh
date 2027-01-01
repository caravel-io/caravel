#!/usr/bin/env bash
# fake-share.sh TO: something in the place of each file that scripts/package.sh has examples/genshare.rs make, as this image has no Rust.
set -euo pipefail
put() {
  mkdir -p "$(dirname "$1")"
  echo "$1" >"$1"
}
for program in caravel caravel-server; do
  put "$1/$program/bash-completion/completions/$program"
  put "$1/$program/fish/vendor_completions.d/$program.fish"
  put "$1/$program/zsh/site-functions/_$program"
done
for folder in ftdetect ftplugin indent syntax; do put "$1/caravel/vim/vimfiles/$folder/caravel.vim"; done
put "$1/caravel/man/man1/caravel.1.gz"
put "$1/caravel/man/man7/caravel-File.7.gz"
put "$1/caravel-server/man/man8/caravel-server.8.gz"
