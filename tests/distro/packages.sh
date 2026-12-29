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

. "${BASH_SOURCE%/*}/lib.sh"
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
run "2 unchanged" "$P{names={'app','lib'}}; $P{name='lib'}"
run "1 changed" "$P{names={'app','lib'}, ensure='absent'}"
echo "  lists ok"

run "virtual package provided by real" "$P{name='virt'}"
run "virtual package provided by real" "$P{name='virt'}" --check
run "no package named dem." "$P{name='dem.'}"
run "no package named nope" "$P{name='nope'}" --check
run "2 would change" "$P{name='lib'}; $P{name='nope'}" --check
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

# When the index is refreshed. A repository is published without telling the package manager, and
# what Caravel runs is counted.
if command -v apt-get >/dev/null; then
  offer() { (cd "$1" && dpkg-scanpackages --multiversion . >Packages 2>/dev/null); }
  # "copy:", as apt reads the packages of a "file:" repository from the repository itself.
  repo() { echo "deb [trusted=yes] copy:$2 ./" >"/etc/apt/sources.list.d/$1.list"; }
  second="/etc/apt/sources.list.d/second.list', content='deb [trusted=yes] copy:/tmp/second ./"
  tool=apt-get empty="rm -rf /var/lib/apt/lists/*"
else
  offer() { createrepo_c -q "$1"; }
  repo() { printf '[%s]\nname=%s\nbaseurl=file://%s\ngpgcheck=0\n' "$1" "$1" "$2" >"/etc/yum.repos.d/$1.repo"; }
  second="/etc/yum.repos.d/second.repo', content='[second]\\nname=second\\nbaseurl=file:///tmp/second\\ngpgcheck=0\\n"
  tool=dnf empty="dnf -q clean all"
fi
mkdir -p /tmp/second
# As root, Caravel only looks for programs in the standard folders.
counter=/usr/local/sbin/$tool
printf '#!/bin/sh\necho "$*" >>/tmp/calls\nexec /usr/bin/%s "$@"\n' $tool >$counter
chmod 755 $counter
# refreshes N WANT CODE: like run, and require N refreshes.
refreshes() {
  local n=$1 got; shift
  : >/tmp/calls
  run "$@"
  got=$(grep -cE ' update$|makecache' /tmp/calls) || true
  [ "$got" = "$n" ] || { cat /tmp/calls; fail "$got refreshes instead of $n from: $2"; }
}
age() { touch -d '2 hours ago' /var/lib/caravel/state/package-index; }
repo local $work
pkg one "$(full 1.0)"; pkg two "$(full 1.0)"; offer $work
refreshes 1 "2 changed" "$P{name='one'} $P{name='two'}"
refreshes 0 "3 unchanged" "$P{name='one'} $P{name='two', refresh=true} $P{name='nope', ensure='absent'}"
pkg one "$(full 2.0)"; offer $work
refreshes 0 "1 unchanged" "$P{name='one', ensure='latest'}" # less than an hour old
age
refreshes 0 "1 unchanged" "$P{name='one', ensure='latest'}" --check
refreshes 1 "2 changed" "$P{name='one', ensure='latest'} $P{name='demo', ensure='latest'}"
refreshes 0 "2 unchanged" "$P{name='one', ensure='latest'} $P{name='demo', ensure='latest'}"
pkg one "$(full 3.0)"; offer $work
refreshes 1 "1 changed" "$P{name='one', version='3.0*'}"
echo "  refreshing when needed ok"

pkg three "$(full 1.0)"; offer $work
refreshes 0 "no package named three in the package index, which check mode does not" "$P{name='three'}" --check
refreshes 0 "which is not refreshed with refresh = false" "$P{name='three', refresh=false}"
refreshes 1 "1 changed" "$P{name='three'}"
refreshes 1 "no package named nope" "$P{name='nope'}"
# A repository added halfway.
pkg four "$(full 1.0)"; pkg five "$(full 1.0)"; mv $work/five* /tmp/second/; offer $work; offer /tmp/second
run "3 changed" "$P{name='four'} caravel.core.File{path='$second'} $P{name='five'}"
echo "  unknown names ok"

pkg six "$(full 1.0)"; offer $work
$empty
refreshes 0 "1 would change" "$P{name='six'}" --check
refreshes 1 "1 changed" "$P{name='six'}"
echo "  no index ok"

# A repository that stopped working. The others still do.
age; mv $work $work.gone
! command -v bc >/dev/null || fail "bc is there already"
refreshes 1 "warning: the package index could not be refreshed: Failed to" "$P{name='one', ensure='latest'}"
refreshes 1 "2 unchanged" "$P{name='one', ensure='latest'} $P{name='demo', ensure='latest'}"
refreshes 1 "1 changed" "$P{name='bc'}"
refreshes 1 "no package named nope; the package index could not be refreshed: Failed to" "$P{name='nope'}"
# One that never worked. apt still uses the others, and dnf does not.
$empty
if command -v apt-get >/dev/null; then
  run "1 changed" "$P{name='bc', ensure='absent'}"
  refreshes 1 "1 changed" "$P{name='bc'}"
else
  refreshes 0 "1 unchanged" "$P{name='bc'}"
  refreshes 1 "Failed to download metadata for repo 'local'" "$P{name='nope'}"
  refreshes 0 "Failed to download metadata for repo 'local'" "$P{name='nope'}" --check
fi
mv $work.gone $work
rm -f /etc/apt/sources.list.d/second.list /etc/yum.repos.d/second.repo $counter
echo "  broken repositories ok"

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
