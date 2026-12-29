#!/usr/bin/env bash
# Runs as root inside a test container: Package from every state to every other, odd versions, holds,
# failing scripts and broken databases. Only uses a repository of its own.
set -euo pipefail
umask 022
work=/tmp/pkgs
mkdir -p $work /root/repos && cd /
P=caravel.core.Package
if command -v apt-get >/dev/null; then F=apt; else F=dnf; fi
. "${BASH_SOURCE%/*}/../lib.sh"

# mk NAME VERSION [FIELD] [SCRIPT] [ARCH]: FIELD is a line of the control or spec file, SCRIPT runs before installing.
if [ $F = apt ]; then
  mv /etc/apt/sources.list /etc/apt/sources.list.d/* /root/repos/ 2>/dev/null || true
  mk() {
    local d; d=$(mktemp -d); chmod 755 "$d"; mkdir "$d/DEBIAN"
    printf 'Package: %s\nVersion: %s\nArchitecture: %s\nMaintainer: t <t@t>\nDescription: t\n' "$1" "$2" "${5:-all}" >"$d/DEBIAN/control"
    [ -z "${3:-}" ] || echo "$3" >>"$d/DEBIAN/control"
    [ -z "${4:-}" ] || { printf '#!/bin/sh\n%s\n' "$4" >"$d/DEBIAN/preinst"; chmod 755 "$d/DEBIAN/preinst"; }
    dpkg-deb --root-owner-group --build "$d" "$work/$1_${2//:/%3a}_${5:-all}.deb" >/dev/null; rm -rf "$d"
  }
  publish() {
    (cd $work && dpkg-scanpackages --multiversion . >Packages 2>/dev/null)
    echo "deb [trusted=yes] copy:$work ./" >/etc/apt/sources.list.d/local.list
    apt-get update -q >/dev/null 2>&1
  }
  version() { dpkg-query -W -f='${db:Status-Status} ${Version}\n' "$1" 2>/dev/null | sed -n 's/^installed //p'; }
  set_to() { if [ "$2" = none ]; then dpkg --purge "$1"; else apt-get install -y --allow-downgrades "$1=$2"; fi >/dev/null 2>&1; }
  requires=Depends
else
  mv /etc/yum.repos.d/* /root/repos/ 2>/dev/null || true
  mk() {
    local d v=${2#*:}; d=$(mktemp -d)
    {
      printf 'Name: %s\nVersion: %s\nRelease: %s\nSummary: t\nLicense: MIT\nBuildArch: noarch\n' "$1" "${v%-*}" "${v##*-}"
      [ "$v" = "$2" ] || echo "Epoch: ${2%%:*}"
      echo "${3:-}"; printf '%%description\nt\n'
      [ -z "${4:-}" ] || printf '%%pre\n%s\n' "$4"
      echo '%files'
    } >"$d/p.spec"
    rpmbuild -bb --define "_rpmdir $work" "$d/p.spec" >/dev/null 2>&1; rm -rf "$d"
  }
  publish() {
    createrepo_c -q $work
    printf '[local]\nname=local\nbaseurl=file://%s\ngpgcheck=0\nmetadata_expire=0\n' $work >/etc/yum.repos.d/local.repo
    dnf -q clean all >/dev/null
  }
  version() { rpm -q --qf '%|EPOCH?{%{EPOCH}:}|%{VERSION}-%{RELEASE}\n' "$1" | grep -v 'not installed' | paste -sd' '; }
  set_to() { { rpm -e --nodeps --allmatches "$1" || true; [ "$2" = none ] || rpm -i "$work"/noarch/"$1-$2".noarch.rpm; } >/dev/null 2>&1; }
  requires=Requires
fi

for v in 1.0-1 1.5-1 2.0-1; do mk demo $v; done
mk lib 1.0-1; mk app 1.0-1 "$requires: lib"; mk plus 1.0+-1; mk plus 1.0-1; mk g++x+ 1.0-1
mk tilde 1.0~rc1-1; mk tilde 1.0-1; mk ep 2:1.0-1; mk ep 2:1.1-1
mk refuses 1.0-1 "" "echo 'no way' >&2; test -e /tmp/allow"
publish

# From each state to each declaration: check says so and does nothing, apply does it, and once.
to() {
  case $2 in
    present) [ "$1" = none ] && echo 2.0-1 || echo "$1" ;;
    absent) echo none ;;
    latest | 2.0-1) echo 2.0-1 ;;
    1.0*) echo 1.0-1 ;;
    '1.*') case $1 in 1.*) echo "$1" ;; *) echo 1.5-1 ;; esac ;;
    # Was a bug: refused, although the documentation has it.
    '1.5-*') echo 1.5-1 ;;
  esac
}
is() { local v; v=$(version demo || true); [ "${v:-none}" = "$1" ] || fail "demo is ${v:-none} instead of $1 after $2"; }
for from in none 1.0-1 1.5-1 2.0-1; do
  for d in present absent latest 1.0-1 '1.*' '1.0*' '1.5-*' 2.0-1; do
    case $d in [pal]*) code="$P{name={'demo'}, ensure='$d'}" ;; *) code="$P{name='demo', version='$d'}" ;; esac
    set_to demo $from || true; is $from "setting it up"
    want=$(to $from "$d")
    if [ "$want" = $from ]; then
      run "1 unchanged" "$code" --check; run "1 unchanged" "$code"
    else
      run "1 would change" "$code" --check; is $from "check of $d"; run "1 changed" "$code"
    fi
    is "$want" "$d from $from"; run "1 unchanged" "$code"
  done
done
echo "  every state to every other ok"

run "1 changed" "$P{name='plus', version='1.0+-1'}"; [ "$(version plus)" = 1.0+-1 ] || fail "plus"
run "1 changed" "$P{name='g++x+'}"; run "1 changed" "$P{name='g++x+', ensure='absent'}"
run "1 changed" "$P{name='tilde', version='1.0~rc1-1'}"; run "1 changed" "$P{name='tilde', ensure='latest'}"
[ "$(version tilde)" = 1.0-1 ] || fail "1.0 is newer than 1.0~rc1"
run "1 changed" "$P{name='ep', version='2:1.0-1'}"; run "1 unchanged" "$P{name='ep', version='1.0*'}"
for n in -y --help 'demo;id' '$(id)' 'demo*' demo- demo=1 ./x.deb @core '~nx' '?x' ''; do run "invalid package name" "$P{name='$n'}"; done
for v in -1 '*' '1*0' '>=1' '1;id' '1/x' 1- ''; do run "invalid version" "$P{name='demo', version='$v'}"; done
run "demo is in the list twice" "$P{name={'demo', 'demo'}}"
echo "  odd names and versions ok"

# One of two cannot be installed: the run fails, and the next one does what is left.
rm -f /tmp/allow # packages.sh leaves it
set_to lib none || true
run "failed: Package lib, refuses" "$P{name={'lib', 'refuses'}}"
touch /tmp/allow
run "refuses installed" "$P{name={'lib', 'refuses'}}"
run "1 unchanged" "$P{name={'lib', 'refuses'}}"
rm /tmp/allow
echo "  a failing script ok"

run "1 changed" "$P{name='app'}"; run "1 changed" "$P{name='lib', ensure='absent'}"
[ -z "$(version app || true)" ] || fail "app is there without lib"
echo "  removing what others need ok"


# Was a bug: a failing dpkg-query or rpm counts as "not installed", here with a full /tmp.
full_disk() {
  set_to demo 2.0-1 || true
  mount -t tmpfs -o size=64k tmpfs /mnt; dd if=/dev/zero of=/mnt/full bs=1k count=64 2>/dev/null || true
  echo "$P{name='demo', ensure='absent'}" >/tmp/t.cvl
  out=$(TMPDIR=/mnt caravel apply /tmp/t.cvl 2>&1) || true
  umount /mnt
  ! grep -q "1 unchanged" <<<"$out" || fail "says that an installed package is absent, with a full /tmp"
}
full_disk

# Was a bug: a package that is declared stays marked as a dependency, and goes with the one that needed it.
dependency() {
  set_to app none || true; set_to lib none || true
  if [ $F = apt ]; then apt-get install -y app; else dnf -y install app; fi >/dev/null 2>&1
  run "2 changed" "$P{name='lib'} $P{name='app', ensure='absent'}"
  [ -n "$(version lib || true)" ] || fail "lib is declared present, and was removed as an unused dependency"
}
dependency

# Was a bug: check mode does not notice that there is no such version.
no_version() { set_to demo none || true; run "failed" "$P{name='demo', version='9.9*'}" --check; }
no_version

if [ $F = apt ]; then
  # Was a bug: without the epoch, a pin only works where the package is there already.
  epoch() { set_to ep none || true; run "1 changed" "$P{name='ep', version='1.0*'}"; }
  epoch
  # Was a bug: the reason is drowned in progress bars.
  noise() { dpkg --purge refuses >/dev/null 2>&1 || true; run "failed" "$P{name='refuses'}"; ! grep -q '5%' <<<"$out" || fail "progress bars in an error"; }
  noise
  # Was a bug: apt-get update and the download do not wait for another apt.
  lock() {
    perl -e 'use Fcntl; open(F,">","/var/lib/apt/lists/lock"); $l=pack("s s x4 q q i x4",F_WRLCK,0,0,0,0); fcntl(F,F_SETLK,$l) or die; sleep 3' &
    sleep 0.5; set_to lib none || true; run "1 resource" "$P{name='lib'}"; wait
    ! grep -q "Could not get lock" <<<"$out" || fail "does not wait for the lock of the index"
  }
  lock
  # Was a bug: "latest" trusts its note of the last refresh when there is no index at all.
  no_lists() {
    set_to demo 1.0-1 || true; run "1 resource" "$P{name='lib', ensure='latest'}"; rm -rf /var/lib/apt/lists/*
    run "1 changed" "$P{name='demo', ensure='latest'}"
  }
  no_lists
else
  # Was a bug: dnf reads "demo-1*" as a name first.
  other_package() {
    mk demo-1tools 9.0-1; publish; set_to demo none || true
    run "1 changed" "$P{name='demo', version='1*'}"
  }
  other_package
  dnf -y remove demo-1tools >/dev/null 2>&1; rm -f $work/noarch/demo-1tools*; publish
  # Was a bug: a version without its release is installed, and then called a failure.
  release() { set_to demo none || true; run "there is no version 1.5 of demo; the repositories have 2.0-1, 1.5-1" "$P{name='demo', version='1.5'}"; }
  release
  # Was a bug: the same for an epoch of 0, as dnf repoquery shows it.
  epoch() { set_to demo none || true; run "1 changed" "$P{name='demo', version='0:1.5-1'}"; }
  epoch
  # Was a bug: of several versions side by side, as with kernels, only the oldest counts.
  side_by_side() {
    for v in 1.0-1 2.0-1; do mk krn $v "Provides: installonlypkg(kernel)"; done; publish
    set_to krn 1.0-1 || true
    run "1 changed" "$P{name='krn', version='2.0-1'}"
  }
  side_by_side
  # Was a bug: an update that dnf skips is reported as a change, on every run.
  skipped() {
    mk brk 1.0-1; mk brk 2.0-1 "Requires: nowhere"; publish; set_to brk 1.0-1 || true
    cp /etc/dnf/dnf.conf /root/dnf.conf; sed -i '/^best/d' /etc/dnf/dnf.conf; echo best=False >>/etc/dnf/dnf.conf
    run "1 resource" "$P{name='brk', ensure='latest'}"; cp /root/dnf.conf /etc/dnf/dnf.conf
    ! grep -q "1 changed" <<<"$out" || fail "says that it changed a package that is still $(version brk)"
  }
  skipped
  cp /root/dnf.conf /etc/dnf/dnf.conf 2>/dev/null || true
  # Was a bug: a package that another one replaced: the message does not say so, and every run fails.
  replaced() {
    mk old 1.0-1; mk new 2.0-1 "Obsoletes: old"; publish; set_to old 1.0-1 || true
    run "may have replaced it" "$P{name='old', ensure='latest'}"
  }
  replaced
fi

# A declared package that another one brought along is marked, so that autoremove leaves it.
mk helper 1.0-1; mk needy 1.0-1 "$requires: helper"; publish
run "1 changed" "$P{name='needy'}"
run "Package helper (marked as wanted)" "$P{name='helper'}"
run "1 unchanged" "$P{name='helper'}"; run "2 resources: 2 unchanged" "$P{name='helper'} $P{name='needy'}"
# Was a bug: every run asked dnf or apt-mark again, which is slow. They must not be needed now, and a mark that is gone is still noticed.
slow=$(command -v apt-mark || command -v dnf); mv "$slow" "$slow.away"; printf '#!/bin/sh\necho was asked >&2; exit 9\n' >"$slow"; chmod 755 "$slow"
run "1 unchanged" "$P{name='helper'}"
mv "$slow.away" "$slow"
if [ $F = apt ]; then apt-mark auto helper; else dnf -y mark remove helper; fi >/dev/null 2>&1
run "Package helper (marked as wanted)" "$P{name='helper'}"
run "1 changed" "$P{name='needy', ensure='absent'}"
if [ $F = apt ]; then apt-get -y autoremove; else dnf -y autoremove; fi >/dev/null 2>&1
[ "$(version helper)" = 1.0-1 ] || fail "autoremove took a declared package"
run "1 unchanged" "$P{name='helper'}"

# dpkg was interrupted.
if [ $F = apt ]; then
  mk late 1.0-1; publish
  cp /var/lib/dpkg/status /root/status; mkdir -p /var/lib/dpkg/updates
  printf 'Package: helper\nStatus: install ok unpacked\nPriority: optional\nSection: misc\nMaintainer: t <t@t>\nArchitecture: all\nVersion: 1.0-1\nDescription: t\n' >/var/lib/dpkg/updates/0001
  run "1 changed" "$P{name='late'}"; grep -q "dpkg was interrupted" <<<"$out" || fail "did not say so: $out"
  [ "$(version helper) $(version late)" = "1.0-1 1.0-1" ] || fail "dpkg did not finish"
fi
rm -f /etc/apt/sources.list.d/local.list /etc/yum.repos.d/local.repo
mv /root/repos/* "$([ $F = apt ] && echo /etc/apt/sources.list.d || echo /etc/yum.repos.d)"/ 2>/dev/null || true
if [ -f /etc/apt/sources.list.d/sources.list ]; then mv /etc/apt/sources.list.d/sources.list /etc/apt/; fi
