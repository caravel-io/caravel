#!/usr/bin/env bash
# Runs inside a test container: caravel-server from its package, and this machine as its first host.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
fail() {
  echo "FAIL: $*" >&2
  systemctl status caravel-server caravel-agent --no-pager -l >&2 || true
  journalctl -u caravel-server -u caravel-agent --no-pager -n 50 >&2 || true
  exit 1
}
# soon WANT COMMAND...: the same, within half a minute.
soon() {
  local want=$1
  shift
  # A host waits for up to 80 seconds when the server was started again several times in a row.
  for _ in $(seq 200); do
    ! "$@" 2>&1 | grep -F -- "$want" >/dev/null || return 0
    sleep 0.5
  done
  says "$want" "$@"
}
other() { (cd / && setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/nonexistent "$@"); }
# How many processes hold a connection to the server. Not every image has pgrep.
connections() {
  local file words count=0
  for file in /proc/[0-9]*/cmdline; do
    words=$(tr '\0' ' ' <"$file" 2>/dev/null) || continue
    [[ $words != *"caravel agent connect"* ]] || count=$((count + 1))
  done
  echo "$count"
}
data=/var/lib/caravel-server
systemctl disable --now --quiet caravel-agent 2>/dev/null || true
rm -rf /etc/caravel/config.toml /var/lib/caravel /etc/systemd/system/caravel-agent.service

install() { if command -v dpkg >/dev/null; then dpkg -i /packages/*.deb; else rpm -U --force /packages/*.rpm; fi; }
install >/dev/null
says "caravel-server init" caravel-server hosts
systemctl is-active --quiet caravel-server && fail "it runs before init"
says "needs root" other caravel-server init localhost
out=$(caravel-server init localhost 127.0.0.1)
echo "$out" | sed 's/^/    /'
says "created the CA, valid until 20" echo "$out"
says "caravel-server is running, on port 9140" echo "$out"
systemctl is-enabled --quiet caravel-server || fail "not enabled"
says "the web GUI at https://localhost:9141" echo "$out"
says "kept the CA" caravel-server init localhost 127.0.0.1
says "with other names" caravel-server init example.org
# In a container with systemd, `docker exec` starts a shell with this mask. Hosts refuse settings that everybody can change.
rm -rf /tmp/server-etc
(umask 0 && caravel-server init localhost --config /tmp/server-etc/server.toml >/dev/null)
[ "$(stat -c %a /tmp/server-etc)" = 755 ] || fail "everybody can change the folder of the settings"
rm -rf /tmp/server-etc

# It is not root, and its files are its own.
pid=$(systemctl show -p MainPID --value caravel-server)
[ "$(stat -c %U /proc/"$pid")" = caravel-server ] || fail "runs as $(stat -c %U /proc/"$pid")"
grep -q '^CapEff:\s*0000000000000000$' /proc/"$pid"/status || fail "it has capabilities"
grep -q '^NoNewPrivs:\s*1$' /proc/"$pid"/status || fail "it can get more rights"
grep -q '^Max open files *65536' /proc/"$pid"/limits || fail "too few open files"
[ "$(stat -c '%a %U' $data)" = "700 caravel-server" ] || fail "folder: $(stat -c '%a %U' $data)"
says "no host has joined yet" caravel-server hosts
odd=$(find $data ! -user caravel-server -o -type f -perm /077)
[ -z "$odd" ] || fail "wrong owner or mode: $odd"
says "Permission denied" other cat $data/psk
says "needs root" other caravel-server psk show
if systemd-analyze security --help >/dev/null 2>&1; then
  systemd-analyze security caravel-server.service --no-pager 2>/dev/null | tail -1 | sed 's/^/    /' || true
fi
echo "  package and init ok"

# Not every machine that this runs on has a number, so make one up.
mount -t tmpfs tmpfs /sys/class
mkdir -p /sys/class/dmi/id
echo A >/sys/class/dmi/id/product_uuid

# With the pre-shared key, also from a pipe.
cat >/tmp/server-a.cvl <<'EOF'
caravel.core.File{ path = "/tmp/server-file", content = "x\n" }
EOF
out=$(caravel-server psk show | caravel agent enroll localhost --name web1 --psk-file -)
echo "$out" | sed 's/^/    /'
says "joined localhost:9140 as web1" echo "$out"
says "the agent is running" echo "$out"
soon "server: localhost, connected, as web1" caravel agent status
says "server: localhost, connected, as web1" other caravel agent status
# Without systemd, joining does not start the agent. Others can see that the host has joined all the same.
systemctl stop caravel-agent
rm -f /var/lib/caravel/state/{agent,last-run}.json
says "server: localhost, joined, as web1" other caravel agent status
systemctl start caravel-agent
soon "server: localhost, connected, as web1" caravel agent status
rm -f /tmp/server-file
caravel apply /tmp/server-a.cvl >/dev/null
soon "1 changed" caravel-server hosts
caravel-server hosts | sed 's/^/    /'
says "changed: File /tmp/server-file" caravel-server hosts show web1
[ "$(stat -c %a /var/lib/caravel/state/identity.json)" = 600 ] || fail "others can read the identity"
[ "$(stat -c %a /var/lib/caravel/outbox)" = 700 ] || fail "others can read the reports"
[ "$(connections)" = 1 ] || fail "not one connection"
echo "  joining and reports ok"

# Its packages, as its own tools list them.
if command -v dpkg >/dev/null; then
  want=$(dpkg-query -W -f '${db:Status-Status} ${Version}\n' bash | sed -n 's/^installed //p')
  all=$(dpkg-query -W -f '${db:Status-Status}\n' | grep -c '^installed$')
else
  want=$(rpm -q --qf '%{VERSION}-%{RELEASE}' bash)
  all=$(rpm -qa --qf '%{NAME} %{EPOCH} %{VERSION} %{RELEASE} %{ARCH}\n' | grep -v ^gpg-pubkey | sort -u | wc -l)
fi
says "$want" caravel-server packages bash --hosts web1
got=$(caravel-server packages --hosts web1 | tail -n +2 | wc -l)
[ "$got" = "$all" ] || fail "$got packages instead of $all"
says "web1" caravel-server packages 'bas*'
says "no host has sent a package nosuch" caravel-server packages nosuch
caravel config set server.package_info false >/dev/null
caravel apply /tmp/server-a.cvl >/dev/null
soon "no list of packages from web1" caravel-server packages --hosts web1
echo "  packages ok"

# The web GUI, accounts, tokens and the audit log. Not every image has curl.
web=https://localhost:9141
says "needs root" other caravel-server admins add eve
out=$(caravel-server admins add blackbeard)
says "SHA-256 fingerprint" echo "$out"
link=$(grep -o 'https://.*/welcome/.*' <<<"$out")
if command -v curl >/dev/null; then
  page() { curl -ksS --noproxy '*' --cookie /tmp/server-jar --cookie-jar /tmp/server-jar "$@"; }
  says "Come aboard" page $web/sign-in
  [ "$(page -o /dev/null -w '%{redirect_url}' $web/)" = $web/sign-in ] || fail "it shows hosts to anyone"
  says "Refused" page -d 'password=seven dry ship biscuits' "$link"
  page -H "Origin: $web" --data-urlencode 'password=seven dry ship biscuits' \
    --data-urlencode 'again=seven dry ship biscuits' "$link"
  says 'href="/hosts/web1"' page $web/
  says "sign in" page $web/audit
  says "blackbeard, web, from " caravel-server audit
  caravel-server admins reset blackbeard >/dev/null
  [ "$(page -o /dev/null -w '%{redirect_url}' $web/)" = $web/sign-in ] || fail "still signed in"
fi
says "removed blackbeard" caravel-server admins remove blackbeard
mkdir -p /tmp/server-project
echo 'caravel.core.File{ path = "/tmp/x", content = facts.os.name }' >/tmp/server-project/init.cvl
(umask 077 && caravel-server tokens add ci --facts >/tmp/server-token 2>/dev/null)
says "web1 is valid" caravel validate /tmp/server-project --server localhost --token-file /tmp/server-token
# The manifest of its agent is in its facts, so what that needs on web1 has to be there.
mkdir -p /tmp/server-project/manifests/role
echo 'print(require("data/" .. facts.network.hostname).port)' >/tmp/server-project/manifests/role/web.cvl
caravel config set source.git /tmp/server-project manifest manifests/role/web.cvl >/dev/null
caravel apply /tmp/server-a.cvl >/dev/null
full() { caravel validate /tmp/server-project --server localhost --token-file /tmp/server-token; }
soon "error: web1: manifests/role/web.cvl:1: require(" full
says "no mistakes" caravel lint /tmp/server-project
mkdir -p /tmp/server-project/data
echo 'return { port = 80 }' >"/tmp/server-project/data/$(hostname -s).cvl"
says "web1 is valid" full
caravel config unset source manifest >/dev/null
caravel-server tokens remove ci >/dev/null
says "does not work" caravel validate /tmp/server-project --server localhost --token-file /tmp/server-token
odd=$(find $data ! -user caravel-server -o -type f -perm /077)
[ -z "$odd" ] || fail "wrong owner or mode: $odd"

# Modules, in a folder of their own that is a mount. The commands run as the user of the service, also with git.
folder=/mnt/caravel-modules
mkdir -p $folder /etc/systemd/system/caravel-server.service.d
printf '[Service]\nReadWritePaths=-%s\n' $folder >/etc/systemd/system/caravel-server.service.d/modules.conf
printf '[modules]\nfolder = "%s"\n' $folder >>/etc/caravel/server.toml
says "Permission denied" caravel-server modules init
[ -z "$(ls -A $folder)" ] || fail "something was written"
cp -a $data/modules/.caravel-modules /tmp/server-mark
mount -t tmpfs -o mode=700,uid="$(id -u caravel-server)",gid="$(id -g caravel-server)" tmpfs $folder
cp -a /tmp/server-mark $folder/.caravel-modules
says "is ready for modules" caravel-server modules init
systemctl daemon-reload
systemctl restart caravel-server || fail "it does not start with another folder"
mkdir -p /srv/server-web
printf '[module]\nname = "web"\n' >/srv/server-web/Caravel.toml
cat >/srv/server-web/Note.cvl <<'EOF'
--- Writes a note.
---
--- ```lua
--- caravel.web.Note{ path = "/tmp/note" }
--- ```
export type Params = {
  --- Where it goes.
  path: string,
}

return function(params: Params)
  caravel.core.File{ path = params.path, content = "ahoy\n" }
end
EOF
(cd /srv/server-web && caravel module build >/dev/null)
if command -v git >/dev/null; then
  git -C /srv/server-web init --quiet
  git -C /srv/server-web add .
  git -C /srv/server-web -c user.name=a -c user.email=a@example.org commit --quiet -m one
  echo x >/srv/server-web/not-committed.cvl
  says "not committed: not-committed.cvl" caravel-server modules add /srv/server-web --tag v1.0.0
  rm /srv/server-web/not-committed.cvl
fi
says "added web v1.0.0" caravel-server modules add /srv/server-web --tag v1.0.0
(umask 077 && caravel-server tokens add publisher --publish web >/tmp/server-token 2>/dev/null)
publish() { (cd /srv/server-web && caravel module publish --server localhost --tag "$1" --token-file /tmp/server-token); }
says "unchanged: web v1.0.0" publish v1.0.0
# Other code, as a host that has the same code already asks for nothing.
sed -i 's/content = "ahoy/content = "ahoy again/' /srv/server-web/Note.cvl
if command -v git >/dev/null; then
  git -C /srv/server-web -c user.name=a -c user.email=a@example.org commit --quiet -am two
  says "the tag v1.0.0 is on another commit" publish v1.0.0
  git -C /srv/server-web tag --delete v1.0.0 >/dev/null
fi
says "never replaced" publish v1.0.0
says "published web v1.1.0" publish v1.1.0
# This host has joined, so it needs no token.
rm -rf /tmp/server-project
mkdir -p /tmp/server-project
: >/tmp/server-project/Caravel.toml
(cd /tmp/server-project && caravel module add web --server localhost --tag v1.1.0 >/dev/null) || fail "module add"
echo 'caravel.web.Note{ path = "/tmp/server-note" }' >/tmp/server-project/init.cvl
says "changed: File /tmp/server-note" caravel apply /tmp/server-project
says "last downloaded" caravel-server modules show web
odd=$(find $folder ! -user caravel-server -o -type f -perm /077)
[ -z "$odd" ] || fail "wrong owner or mode: $odd"

# The mount goes away, and the server starts without it. Hosts notice nothing until they need a module.
systemctl stop caravel-server
cp -a $folder /tmp/server-modules
umount $folder
systemctl start caravel-server || fail "it does not start without its folder"
soon "it is not there" journalctl -u caravel-server --no-pager
soon "connected, as web1" caravel agent status
says "unchanged" caravel apply /tmp/server-project
sed -i s/v1.1.0/v1.0.0/ /tmp/server-project/Caravel.toml
update() { (cd /tmp/server-project && caravel module update); }
says "cannot use its folder with the modules now" update
[ -z "$(ls -A $folder)" ] || fail "something was written beneath the mount"
sed -i '/^\[modules\]/,$d' /etc/caravel/server.toml
rm -rf /etc/systemd/system/caravel-server.service.d /srv/server-web /tmp/server-note
rmdir $folder
systemctl daemon-reload
systemctl restart caravel-server
# Back to the folder that it has by itself, with the files, which the backup below has to have.
says "No such file" caravel-server modules verify
cp -a /tmp/server-modules/. $data/modules/
says "all files are as they should be" caravel-server modules verify
echo "  modules ok"

# A certificate of the admin, which the service has to be able to read.
cp /etc/caravel/server.toml /tmp/server-toml
sed '/BEGIN CERT/,/END CERT/!d' $data/web.pem >/etc/caravel/web.pem
(umask 077 && sed '/BEGIN PRIV/,/END PRIV/!d' $data/web.pem >/etc/caravel/web.key)
printf '[web]\ncert = "/etc/caravel/web.pem"\nkey = "/etc/caravel/web.key"\n' >>/etc/caravel/server.toml
systemctl restart caravel-server 2>/dev/null && fail "it runs without its key"
says "reading /etc/caravel/web.key: Permission denied" journalctl -u caravel-server --no-pager
chgrp caravel-server /etc/caravel/web.key && chmod 640 /etc/caravel/web.key
systemctl reset-failed caravel-server
systemctl restart caravel-server || fail "it does not take the certificate"
cp /tmp/server-toml /etc/caravel/server.toml
systemctl restart caravel-server
rm /etc/caravel/web.pem /etc/caravel/web.key
soon "connected, as web1" caravel agent status
echo "  web GUI and tokens ok"

# The server is away for a while.
systemctl stop caravel-server
rm /tmp/server-file
caravel apply /tmp/server-a.cvl >/dev/null
soon "unreachable since" caravel agent status
systemctl start caravel-server
soon "connected, as web1" caravel agent status
soon "1 changed" caravel-server hosts
echo "  server away ok"

# On a copied disk: the firmware says another number.
systemctl stop caravel-agent
echo B >/sys/class/dmi/id/product_uuid
systemctl start caravel-agent
soon "waiting for approval" caravel agent status
says "this disk was copied" journalctl -u caravel-agent --no-pager
says "joined" caravel-server hosts show web1
says "waiting" caravel-server hosts
umount /sys/class
echo "  copied disk ok"

systemctl stop caravel-agent
says "stopped" journalctl -u caravel-agent --no-pager
sleep 0.5
[ "$(connections)" = 0 ] || fail "the connection outlived the agent"
says "add --yes" caravel-server hosts remove web1 </dev/null
says "removed web1" caravel-server hosts remove web1 --yes
says "there is no host web1" caravel-server hosts show web1

# A backup while it runs, by root for root. It is then all that is left of the server.
umask 022
caravel-server admins add carl >/dev/null
# With times, and not "5 s ago", which changes meanwhile. All of the log, apart from what the backup and the restart add.
state() {
  caravel-server fingerprint; caravel-server admins; caravel-server modules --output json
  caravel-server audit --lines 100000 | grep -v "make backup\|start server"
}
before=$(state)
grep -q carl <<<"$before" || fail "nothing to restore"
says "saved /root/backup.tar.gz" caravel-server backup /root/backup.tar.gz
[ "$(tar -tzf /root/backup.tar.gz | grep -cE '/modules/[0-9a-f]{64}$')" = 2 ] || fail "not both versions are in the backup"
[ "$(stat -c %U:%a /root/backup.tar.gz)" = root:600 ] || fail "others can read the backup"
caravel-server backup - | tar -tz >/dev/null || fail "no backup on standard output"
says "make backup" caravel-server audit
says "needs root" other caravel-server backup /tmp/backup.tar.gz
systemctl stop caravel-server
rm -rf $data /etc/caravel/server.toml
tar -xzf /root/backup.tar.gz -C /
systemctl start caravel-server
[ "$(stat -c %U:%a $data $data/server.db $data/ca.key | xargs)" = "caravel-server:700 caravel-server:600 caravel-server:600" ] ||
  fail "restored with $(stat -c %U:%a $data $data/server.db $data/ca.key | xargs)"
diff <(echo "$before") <(state) || fail "restored something else"
says "all files are as they should be" caravel-server modules verify
pid=$(systemctl show -p MainPID --value caravel-server)
rm /root/backup.tar.gz
echo "  backup ok"

# An upgrade restarts it, and keeps everything. Removing the package keeps the data.
print=$(caravel-server fingerprint)
install >/dev/null
[ "$(systemctl show -p MainPID --value caravel-server)" != "$pid" ] || fail "not restarted"
soon "$print" caravel-server fingerprint
systemctl is-active --quiet caravel-server || fail "not running after an upgrade"
if command -v dpkg >/dev/null; then dpkg -r caravel-server; else rpm -e caravel-server; fi >/dev/null
systemctl is-active --quiet caravel-server && fail "still running"
[ -s $data/ca.key ] || fail "the data is gone"
systemctl disable --quiet caravel-agent
rm -rf /etc/caravel/config.toml /etc/caravel/server.toml $data /tmp/server-jar /var/lib/caravel /tmp/server-*
echo "  upgrade and removal ok"
