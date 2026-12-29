# What the scripts here share. They read it with `. "${BASH_SOURCE%/*}/lib.sh"`, and may define what is here anew.

fail() { echo "FAIL: $*" >&2; exit 1; }

# found WANT: whether $out has it. "0 changed" is not in "10 changed", nor does it count if something failed, as that is in the same line.
found() {
  if [[ $1 != *failed* && $1 =~ ^\ *([0-9]+\ )?((un)?changed|would\ change) ]]; then
    ! grep -q '^failed: ' <<<"$out" || return 1
  fi
  case $1 in
    [0-9]*) grep -qE -- "(^|[^0-9])$(sed 's/[][\\.*^$(){}?+|]/\\&/g' <<<"$1")" <<<"$out" ;;
    *) grep -qF -- "$1" <<<"$out" ;;
  esac
}

# run WANT MANIFEST [OPTIONS]: apply it and require WANT in the output, which stays in $out. An option is split at spaces.
run() {
  local want=$1
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${@:3} 2>&1) || true
  found "$want" || { echo "$out"; fail "expected '$want' from: $(head -c 300 /tmp/t.cvl)"; }
}

# says WANT COMMAND...: run it and require WANT in the output, which stays in $out.
says() {
  local want=$1
  shift
  out=$("$@" 2>&1) || true
  found "$want" || { echo "$out"; fail "expected '$want' from: $*"; }
}
