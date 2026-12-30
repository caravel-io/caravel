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
# For a web server further down, while the repositories of the system are still there.
command -v python3 perl >/dev/null || dnf install -y -q python3 >/dev/null 2>&1 || fail "no Python"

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
for n in -y --help 'demo;id' '$(id)' 'demo*' demo- demo=1 @core '~nx' '?x' ''; do run "invalid package name" "$P{name='$n'}"; done
for n in ./x.deb /opt/x.rpm x.deb; do run "set source to its path" "$P{name='$n'}"; done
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
  lock() { # FILE
    set_to lib none || true
    perl -e 'use Fcntl; open(F,">>",$ARGV[0]); $l=pack("s s x4 q q i x4",F_WRLCK,0,0,0,0); fcntl(F,F_SETLK,$l) or die; sleep 3' "$1" &
    sleep 0.5; run "1 changed" "$P{name='lib'}"; wait
    ! grep -qE "Could not get lock|lock was locked by" <<<"$out" || fail "does not wait for $1"
  }
  lock /var/lib/apt/lists/lock
  # As the daily upgrade does while it installs.
  lock /var/lib/dpkg/lock-frontend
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

# From a file, whose own name says nothing. $work is not a repository for these.
mkdir -p /root/out; repo=$work; work=/root/out
file() { ls -t $(find /root/out -name "$1[-_]$2*") | head -1; }
other=$([ "$(uname -m)" = aarch64 ] && echo x86_64 || echo aarch64)
fdemo='/root/a [1] -y.pkg'
for v in 1.0-1 2.0-1; do mk filed $v "$requires: helper"; cp "$(file filed $v)" /root/filed-$v; done
from() { echo "$P{name='filed', source='$1'${2:-}}"; }
state() { local v; v=$(version filed || true); [ "${v:-none}" = "$1" ] || fail "filed is ${v:-none} instead of $1"; }
set_to helper none || true
cp /root/filed-1.0-1 "$fdemo"
run "would change: Package filed (installed)" "$(from "$fdemo")" --check; state none
run "changed: Package filed (installed)" "$(from "$fdemo")"; state 1.0-1
[ "$(version helper)" = 1.0-1 ] || fail "what it needs did not come from the repository"
run "1 unchanged" "$(from "$fdemo")"; run "1 unchanged" "$(from "$fdemo")" --check
cp /root/filed-2.0-1 "$fdemo"
run "Package filed (1.0-1 -> 2.0-1)" "$(from "$fdemo")" --check; state 1.0-1
run "Package filed (1.0-1 -> 2.0-1)" "$(from "$fdemo")"; state 2.0-1
run "Package filed (2.0-1 -> 1.0-1)" "$(from /root/filed-1.0-1)"; state 1.0-1; run "1 unchanged" "$(from /root/filed-1.0-1)"
if [ $F = apt ]; then apt-mark hold filed >/dev/null; run "filed is held" "$(from "$fdemo")"; apt-mark unhold filed >/dev/null; state 1.0-1; fi
run "holds the package filed" "$P{name='demo', source='$fdemo'}"; run "holds the package filed" "$P{name='demo', source='$fdemo'}" --check
echo junk >/root/junk.deb; run "reading /root/junk.deb as a" "$(from /root/junk.deb)"; state 1.0-1
mkfifo /root/pipe; run "is not a file" "$(from /root/pipe)"; run "is not a file" "$(from /root)"
echo "  from a file ok"

# Of another processor, and a package that needs what no repository has: nothing changes.
if [ $F = apt ]; then
  foreign=$([ "$other" = aarch64 ] && echo arm64 || echo amd64); mk alien 1.0-1 "" "" $foreign; alien=$(file alien 1.0)
else
  d=$(mktemp -d); printf 'Name: alien\nVersion: 1.0\nRelease: 1\nSummary: t\nLicense: MIT\n%%description\nt\n%%files\n' >$d/a.spec
  rpmbuild -bb --target $other --define "_rpmdir /root/out" $d/a.spec >/dev/null 2>&1; alien=$(file alien 1.0); foreign=$other
  rpmbuild -bs --define "_srcrpmdir /root/src" $d/a.spec >/dev/null 2>&1; run "is a source package" "$P{name='alien', source='$(ls /root/src/*)'}" --check
fi
run "is for $foreign, and this system is" "$P{name='alien', source='$alien'}" --check; run "is for $foreign, and this system is" "$P{name='alien', source='$alien'}"
mk lonely 1.0-1 "$requires: nowhere"; run "failed: Package lonely" "$P{name='lonely', source='$(file lonely 1.0)'}"
[ -z "$(version lonely || true)" ] || fail "lonely is there"
echo "  files that do not fit ok"

# A file that an earlier step makes. Nobody can know that in check mode, but only if there is such a step.
rm -f /root/made; make="caravel.core.Exec{command='cp /root/filed-2.0-1 /root/made', creates='/root/made'}"
run "reading source /root/made" "$(from /root/made)" --check
run "Package filed (1.0-1 -> (unknown))" "$make $(from /root/made)" --check; state 1.0-1
run "2 changed" "$make $(from /root/made)"; state 2.0-1; run "2 unchanged" "$make $(from /root/made)"
rm /root/made; run "reading source /root/made" "$(from /root/made)"
run "1 changed" "$(from /root/made ", ensure='absent'")"; state none
echo "  a file that an earlier step makes ok"

# What was killed in a test before this one can have left something.
temporary() { ls -A /var/tmp | grep '^\.caravel-' || true; }
before_downloads=$(temporary)

# From an address: check does not download, and it is downloaded once.
mkdir -p /root/web; cp /root/filed-1.0-1 /root/web/a; cp /root/filed-2.0-1 /root/web/b
cat >/tmp/serve.pl <<'EOF'
use IO::Socket::INET;
$| = 1; $SIG{PIPE} = "IGNORE";
my $s = IO::Socket::INET->new(LocalAddr => "127.0.0.1:8099", Listen => 5, ReuseAddr => 1) or die;
while (my $c = $s->accept) {
  my $first = <$c> // next;
  while (my $line = <$c>) { last if $line =~ /^\r?$/ }
  my ($path) = $first =~ m{^GET /(\w+) } or do { close $c; next };
  print "GET /$path\n";
  open(my $f, "<", "/root/web/$path") or do { print $c "HTTP/1.1 404 None\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"; close $c; next };
  binmode $f; local $/; my $text = <$f>;
  print $c "HTTP/1.1 200 OK\r\nContent-Length: " . length($text) . "\r\nConnection: close\r\n\r\n$text";
  close $c;
}
EOF
# Debian has no Python here, and Rocky not all of Perl. Without -u, Python 3.6 would keep its log to itself.
if command -v python3 >/dev/null; then
  (cd /root/web && exec python3 -u -m http.server 8099 --bind 127.0.0.1) >/root/web.log 2>&1 &
else
  perl /tmp/serve.pl >/root/web.log 2>&1 &
fi
server=$!
for i in $(seq 50); do ! (: </dev/tcp/127.0.0.1/8099) 2>/dev/null || break; sleep 0.1; done; [ $i -lt 50 ] || fail "no server"
export no_proxy=127.0.0.1 NO_PROXY=127.0.0.1
url=http://127.0.0.1:8099; sum() { sha256sum /root/web/$1 | cut -d' ' -f1; }
get() { grep -c "GET /$1" /root/web.log || true; }
a="$(from $url/a ", sha256='$(sum a)'")"; b="$(from $url/b ", sha256='$(sum b)'")"
run "set sha256" "$(from $url/a)"
run "Package filed (installed)" "$a" --check; [ "$(get a)" = 0 ] || fail "check downloaded"
run "is not the file expected" "$(from $url/a ", sha256='$(sum b)'")"; state none
before=$(get a); run "Package filed (installed)" "$a"; state 1.0-1; [ "$(get a)" -gt "$before" ] || fail "nothing was downloaded: $(cat /root/web.log)"
before=$(get a); run "1 unchanged" "$a"; run "1 unchanged" "$a" --check; [ "$(get a)" = "$before" ] || fail "downloaded again"
run "Package filed (1.0-1 -> (unknown))" "$b" --check; run "Package filed (1.0-1 -> 2.0-1)" "$b"; state 2.0-1
# The same version from another address is no change, and that is known from then on.
cp /root/web/b /root/web/c; c="$(from $url/c ", sha256='$(sum c)'")"
run "1 unchanged" "$c"; before=$(get c); run "1 unchanged" "$c"; [ "$(get c)" = "$before" ] || fail "downloaded again"
set_to filed none; run "Package filed (installed)" "$c"; state 2.0-1
kill $server; wait $server 2>/dev/null || true
[ "$(temporary)" = "$before_downloads" ] || fail "left something in /var/tmp"
work=$repo
echo "  from an address ok"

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
