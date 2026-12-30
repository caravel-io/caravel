#!/usr/bin/env bash
# Runs inside a test container, after server.sh: Caravel from the packages on a server, first installed with one command, and then changed
# by its own settings.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
fail() {
  echo "FAIL: $*" >&2
  journalctl -u caravel-server -u caravel-agent --no-pager -n 40 >&2 || true
  exit 1
}
soon() {
  local want=$1
  shift
  for _ in $(seq 60); do
    ! "$@" 2>&1 | grep -F -- "$want" >/dev/null || return 0
    sleep 0.5
  done
  says "$want" "$@"
}
new_server() {
  systemctl disable --now --quiet caravel-agent caravel-server 2>/dev/null || true
  rm -rf /etc/caravel/{config,server}.toml /var/lib/caravel /var/lib/caravel-server /etc/systemd/system/caravel-agent.service \
    /etc/systemd/system/caravel-server.service.d /tmp/upgraded
  systemctl daemon-reload
  if command -v dpkg >/dev/null; then dpkg -i /packages/*.deb; else rpm -U --force /packages/*.rpm; fi >/dev/null
  caravel-server init localhost >/dev/null
}
# hold SECONDS: be another program that installs packages. Every image here has one of the two, that of RHEL 8 under a name of its own.
hold() {
  local lock
  for lock in /var/lib/dpkg/lock-frontend /usr/lib/sysimage/rpm/.rpm.lock /var/lib/rpm/.rpm.lock; do [ ! -e $lock ] || break; done
  rm -f /tmp/held
  if command -v perl >/dev/null; then
    perl -e 'use Fcntl; open(F, "+>>", $ARGV[0]) or die; $l = pack("s s x4 q q i x4", F_WRLCK, 0, 0, 0, 0);
      fcntl(F, F_SETLK, $l) or die;
      open(H, ">", "/tmp/held"); close(H); sleep $ARGV[1]' "$lock" "$1" &
  else
    "$(command -v python3 || echo /usr/libexec/platform-python)" -c 'import fcntl, sys, time
f = open(sys.argv[1], "a+"); fcntl.lockf(f, fcntl.LOCK_EX | fcntl.LOCK_NB); open("/tmp/held", "w"); time.sleep(int(sys.argv[2]))' "$lock" "$1" &
  fi
  for _ in $(seq 50); do [ ! -e /tmp/held ] || return 0; sleep 0.1; done
  fail "could not hold $lock"
}
packages() { if command -v dpkg >/dev/null; then ls "$1"/caravel_*.deb; else ls "$1"/caravel-*.rpm; fi; }
add() { caravel-server releases add /releases/"$1"/SHA256SUMS{,.minisig} $(packages /releases/"$1"); }
installed() { if command -v dpkg >/dev/null; then dpkg-query -W -f '${Version}' caravel; else rpm -q caravel; fi; }
if command -v apt-get >/dev/null; then apt-get install -y -q curl >/dev/null 2>&1; fi

# This is not from a package, and the one here is to be.
own=/usr/local/bin/caravel
version=$($own --version | cut -d' ' -f2)
new_server
if out=$(add now 2>&1); then :; else
  # One that is about to be released knows only the real keys.
  grep -qE "not signed by the people|knows no key" <<<"$out" || fail "$out"
  echo "  this build refuses releases that are signed with the key for tests, as it should"
  exit 0
fi
says "added $version" echo "$out"
mv $own /tmp/caravel-kept
back() { mv /tmp/caravel-kept $own; hash -r; }
trap back EXIT
hash -r

# On a host without Caravel. A small system has no sudo, and this is root already.
command=$(caravel-server install-command | sed 's/sudo sh/sh/')
(umask 077 && caravel-server psk show >/root/psk)
hold 5
cd / && install=$(bash -c "$command -s -- --psk-file /root/psk --name first" 2>&1) || fail "$install"
rm /root/psk
echo "$install" | sed 's/^/    /'
says "waiting for another program that installs packages" echo "$install"
says "installed caravel $version" echo "$install"
says "joined localhost:9140 as first" echo "$install"
[ "$(command -v caravel)" = /usr/bin/caravel ] || fail "not from the package"
says "$version" installed
soon "connected, as first" caravel agent status
# Again, which changes nothing. It is the same command for a host that has Caravel.
says "is installed already" bash -c "$command"
says "could not get version 9.9.1 from the server" bash -c "$command -s -- --version 9.9.1"
verified=$(caravel-server install-command --verify | sed 's/sudo sh/sh/')
says "is installed already" bash -c "cd /tmp && $verified"
rm /tmp/caravel-install.sh
echo "  install ok"

# To a version that the server does not have, one that is not what was signed, and one that does not work here.
says "not that of this release" add changed
refused() { # VERSION WHY
  caravel config set version "$1" >/dev/null
  says "$2" caravel agent upgrade
  says "version $1 is set, but could not be installed" caravel agent status
  says "$version" installed
  [ "$(caravel --version)" = "caravel $version" ] || fail "changed to $1"
  [ ! -e /var/lib/caravel/state/upgrade ] || fail "the downloads are still there"
}
refused 9.9.7 "the server has no version 9.9.7"
add 9.9.8 >/dev/null
refused 9.9.8 "this needs a newer kernel"
# The server gives the packages another version than they are.
add 9.9.9 >/dev/null
caravel config set version 9.9.9 >/dev/null
database=/var/lib/caravel-server/server.db
# The SQLite of RHEL 8 and 9 cannot read this database.
if python3 -c "import sqlite3, sys; sys.exit(sqlite3.sqlite_version_info < (3, 37))" 2>/dev/null; then
  python3 - $database <<'EOF'
import sqlite3, sys
db = sqlite3.connect(sys.argv[1])
db.execute("update releases set sums = (select sums from releases where version = '9.9.8'), "
           "signature = (select signature from releases where version = '9.9.8') where version = '9.9.9'")
db.commit()
EOF
  refused 9.9.9 "the server sent version 9.9.8 instead"
fi
caravel-server releases remove 9.9.9 >/dev/null
add 9.9.9 >/dev/null
echo "  refused ok"

# While the agent is paused, it changes nothing. Then it does it by itself, and the new version goes on as the agent.
caravel config set interval 2s >/dev/null
caravel agent pause "testing" >/dev/null
systemctl restart caravel-agent
soon "testing" journalctl -u caravel-agent --no-pager
sleep 5
[ "$(caravel --version)" = "caravel $version" ] || fail "changed while paused"
hold 6
caravel agent resume >/dev/null
soon "9.9.9 runs" cat /tmp/upgraded
says "changed from version $version to 9.9.9" journalctl -u caravel-agent --no-pager
[ "$(caravel --version)" = "caravel 9.9.9" ] || fail "not changed"
! journalctl -u caravel-agent --no-pager | grep -E "lock was locked by|transaction lock" || fail "it did not wait for the other program"
says "9.9.9" installed
systemctl is-active --quiet caravel-agent || fail "the agent stopped"
[ -z "$(ls /var/lib/caravel/state | grep upgrade || true)" ] || fail "something was left"
echo "  upgrade ok"

systemctl disable --now --quiet caravel-agent caravel-server
if command -v dpkg >/dev/null; then dpkg -r caravel; else rpm -e caravel; fi >/dev/null
rm -rf /etc/caravel/config.toml /var/lib/caravel /etc/systemd/system/caravel-agent.service /tmp/upgraded
