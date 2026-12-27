#!/usr/bin/env bash
# Runs inside a test container: Package against a small local repository.
set -euo pipefail
umask 022
work=/tmp/repo
mkdir -p $work && cd $work

# pkg NAME VERSION [depends] [provides]
if command -v apt-get >/dev/null; then
  pkg() {
    local d; d=$(mktemp -d); chmod 755 "$d"; mkdir "$d/DEBIAN"
    {
      printf 'Package: %s\nVersion: %s\nArchitecture: all\nMaintainer: t <t@t>\nDescription: t\n' "$1" "$2"
      [ -z "${3:-}" ] || echo "Depends: $3"
      [ -z "${4:-}" ] || echo "Provides: $4"
    } >"$d/DEBIAN/control"
    dpkg-deb --root-owner-group --build "$d" "$work/${1}_$2.deb" >/dev/null
  }
  publish() {
    (cd $work && dpkg-scanpackages --multiversion . >Packages 2>/dev/null)
    echo "deb [trusted=yes] file:$work ./" >/etc/apt/sources.list.d/local.list
    apt-get update -q >/dev/null
  }
  full() { echo "$1-1"; }
else
  pkg() {
    local d; d=$(mktemp -d)
    {
      printf 'Name: %s\nVersion: %s\nRelease: 1\nSummary: t\nLicense: MIT\nBuildArch: noarch\n' "$1" "${2%-1}"
      [ -z "${3:-}" ] || echo "Requires: $3"
      [ -z "${4:-}" ] || echo "Provides: $4"
      printf '%%description\nt\n%%files\n'
    } >"$d/p.spec"
    rpmbuild --quiet -bb --define "_rpmdir $work" --define "_build_name_fmt %%{NAME}-%%{VERSION}.rpm" "$d/p.spec" >/dev/null
  }
  publish() {
    createrepo_c -q $work
    dnf -q clean metadata >/dev/null
    printf '[local]\nname=local\nbaseurl=file://%s\ngpgcheck=0\nmetadata_expire=0\n' $work >/etc/yum.repos.d/local.repo
  }
  full() { echo "$1-1"; }
fi

fail() { echo "FAIL: $*" >&2; exit 1; }
# run WANT CODE: apply CODE and require WANT in the output.
run() {
  local want=$1 out
  echo "$2" >/tmp/t.cvl
  out=$(caravel apply /tmp/t.cvl ${3:-} 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $2"; }
}
P=caravel.core.Package

pkg demo "$(full 1.0)"
pkg lib "$(full 1.0)"
pkg app "$(full 1.0)" lib
pkg real "$(full 1.0)" "" virt
publish

run "1 changed" "$P{name='demo'}"
run "1 unchanged" "$P{name='demo', ensure='latest'}"
pkg demo "$(full 2.0)"; publish
run "1 would change" "$P{name='demo', ensure='latest'}" --check
run "1 changed" "$P{name='demo', ensure='latest'}"
run "1 unchanged" "$P{name='demo', ensure='latest'}"
echo "  latest ok"

run "1 changed" "$P{name='demo', version='1.0*'}"
run "1 unchanged" "$P{name='demo', version='1.0*'}"
run "1 changed" "$P{name='demo', version='$(full 2.0)'}"
echo "  version pins ok"

run "1 changed" "local p = $P{names={'app','lib'}}; assert(p.versions.app and p.versions.lib and p.ensure == 'present')"
run "1 unchanged" "$P{names={'app','lib'}}"
run "already declared" "$P{names={'app','lib'}}; $P{name='lib'}"
run "1 changed" "$P{names={'app','lib'}, ensure='absent'}"
echo "  lists ok"

run "virtual package provided by real" "$P{name='virt'}"
run "virtual package provided by real" "$P{name='virt'}" --check
run "no package named dem." "$P{name='dem.'}"
run "no package named nope" "$P{name='nope'}" --check
run "2 would change" "$P{name='lib'}; $P{name='nope'}" --check
run "1 would change" "$P{name='nope', refresh=true}" --check
echo "  names ok"

pkg demo "$(full 3.0)"; publish
if command -v apt-get >/dev/null; then
  apt-mark hold demo >/dev/null
  run "is held" "$P{name='demo', ensure='latest'}" --check
  run "is held" "$P{name='demo', ensure='latest'}"
  run "1 unchanged" "$P{name='demo'}"
  apt-mark unhold demo >/dev/null

  # A half-configured package is neither installed nor absent.
  d=$(mktemp -d); chmod 755 "$d"; mkdir "$d/DEBIAN"
  printf 'Package: half\nVersion: 1\nArchitecture: all\nMaintainer: t <t@t>\nDescription: t\n' >"$d/DEBIAN/control"
  printf '#!/bin/sh\ntest -e /tmp/allow\n' >"$d/DEBIAN/postinst"; chmod 755 "$d/DEBIAN/postinst"
  dpkg-deb --root-owner-group --build "$d" $work/half_1.deb >/dev/null; publish
  run "failed: " "$P{name='half'}"
  touch /tmp/allow
  run "1 changed" "$P{name='half'}"
  run "1 changed" "$P{name='half', ensure='absent'}"
  echo "  holds and half-installed ok"
else
  echo 'excludepkgs=demo' >>/etc/yum.repos.d/local.repo
  run "exclude" "$P{name='demo', ensure='latest'}"
  sed -i '/excludepkgs/d' /etc/yum.repos.d/local.repo
  echo "  excludes ok"
fi

# Stopping a run lets the real package manager finish. This package takes 3 seconds to install.
post='touch /tmp/slow-started; sleep 3; touch /tmp/slow-finished'
if command -v apt-get >/dev/null; then
  d=$(mktemp -d); chmod 755 "$d"; mkdir "$d/DEBIAN"
  printf 'Package: slow\nVersion: 1\nArchitecture: all\nMaintainer: t <t@t>\nDescription: t\n' >"$d/DEBIAN/control"
  printf '#!/bin/sh\n%s\n' "$post" >"$d/DEBIAN/postinst"; chmod 755 "$d/DEBIAN/postinst"
  dpkg-deb --root-owner-group --build "$d" $work/slow_1.deb >/dev/null
else
  d=$(mktemp -d)
  printf 'Name: slow\nVersion: 1\nRelease: 1\nSummary: t\nLicense: MIT\nBuildArch: noarch\n%%description\nt\n%%post\n%s\n%%files\n' "$post" >"$d/slow.spec"
  rpmbuild -bb --define "_rpmdir $work" "$d/slow.spec" >/dev/null 2>&1
fi
publish
echo "$P{name='slow'}; caravel.core.File{path='/tmp/slow-after', content='x'}" >/tmp/slow.cvl
caravel apply /tmp/slow.cvl >/tmp/slow.txt 2>&1 &
pid=$!
for _ in $(seq 600); do [ ! -e /tmp/slow-started ] || break; sleep 0.1; done
kill -INT $pid; kill -HUP $pid
! wait $pid || fail "an interrupted run succeeded"
[ -e /tmp/slow-finished ] || { cat /tmp/slow.txt; fail "the package was stopped halfway"; }
[ ! -e /tmp/slow-after ] || fail "went on after being stopped"
grep -q "waiting for .* to finish" /tmp/slow.txt || { cat /tmp/slow.txt; fail "does not say what it waits for"; }
run "1 unchanged" "$P{name='slow'}"
echo "  stopping ok"

# The same for stopping the agent.
run "1 changed" "$P{name='slow', ensure='absent'}"
rm -f /tmp/slow-*
mkdir -p /etc/caravel
echo 'manifest = "/tmp/slow.cvl"' >/etc/caravel/config.toml
caravel agent install >/dev/null
for _ in $(seq 600); do [ ! -e /tmp/slow-started ] || break; sleep 0.1; done
systemctl stop caravel-agent
[ -e /tmp/slow-finished ] || fail "stopping the agent stopped the package halfway"
[ ! -e /tmp/slow-after ] || fail "the agent went on after being stopped"
rm /etc/caravel/config.toml
run "1 unchanged" "$P{name='slow'}"
echo "  stopping the agent ok"
rm -f /etc/apt/sources.list.d/local.list /etc/yum.repos.d/local.repo
