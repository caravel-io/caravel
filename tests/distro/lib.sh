# What the scripts here share. They read it with `. "${BASH_SOURCE%/*}/lib.sh"`, and may define what is here anew.

fail() { echo "FAIL: $*" >&2; exit 1; }

# run WANT MANIFEST [OPTIONS]: apply it and require WANT in the output, which stays in $out. An option is split at spaces.
run() {
  local want=$1
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${@:3} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $(head -c 300 /tmp/t.cvl)"; }
}

# says WANT COMMAND...: run it and require WANT in the output, which stays in $out.
says() {
  local want=$1
  shift
  out=$("$@" 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $*"; }
}
