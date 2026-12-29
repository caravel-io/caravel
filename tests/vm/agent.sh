#!/usr/bin/env bash
# Runs as root in the virtual machine: Caravel as systemd starts it. The agent applies code from git, a
# module in Rust runs from its folders, a cron job applies a manifest, and the server works as its unit says.
#
#   /t/module    a built module `web` with the resource Note, as in tests/rust_module; left out if not there
#   /t/server    a folder with `caravel-server` and the files of packaging/server; left out if not there
set -euo pipefail
umask 022
fail() {
  echo "FAIL: $*" >&2
  denials | tail -n 5 >&2
  journalctl -u caravel-agent -u caravel-server -n 30 --no-pager >&2 || true
  exit 1
}
says() {
  local want=$1 out
  shift
  out=$("$@" 2>&1) || true
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from: $*"; }
}
type() { stat -c %C "$1" | cut -d: -f3; }
is() { [ "$(type "$1")" = "$2" ] || fail "$1 has the type $(type "$1"), not $2"; }
domain() { ps -o label= -p "$(systemctl show -p MainPID --value "$1")" | cut -d: -f3; }
# Everything at these paths has the label that the policy has for it.
labeled() {
  local wrong
  wrong=$(find "$@" -print0 | xargs -0 matchpathcon -V | grep -v ' verified\.$' || true)
  [ -z "$wrong" ] || fail "$wrong"
}
eventually() {
  local what=$1
  shift
  for _ in $(seq 180); do "$@" >/dev/null 2>&1 && return; sleep 1; done
  fail "$what"
}
denials() { ausearch --input-logs -m avc 2>/dev/null | grep 'avc:  denied' || true; }
denied=$(denials | wc -l)
# `story.sh` had some, so if there are none, this looks in the wrong place.
[ "$denied" -gt 0 ] || fail "cannot see what SELinux refuses"
[ "$(getenforce)" = Enforcing ] || fail "SELinux does not enforce"

state=/var/lib/caravel
systemctl disable --now --quiet caravel-agent 2>/dev/null || true
rm -rf /etc/caravel /root/code /root/upstream2 /srv/upstream2 /srv/deploy /srv/tree /opt/owned $state/project /var/cache/caravel
mkdir -p /root/code/files /root/upstream2/logs /root/app/logs
export HOME=/root GIT_CONFIG_GLOBAL=/root/agent.gitconfig
git config --global user.name t
git config --global user.email t@example.org
echo page >/root/upstream2/index.html && echo log >/root/upstream2/logs/a.log
git init -q -b main /root/upstream2 && git -C /root/upstream2 add . && git -C /root/upstream2 commit -qm one
cp -r /root/upstream2 /srv/upstream2
echo page >/root/app/index.html && echo log >/root/app/logs/a.log
tar czf /root/code/files/app.tar.gz -C /root app && rm -r /root/app
modules=""
note=""
if [ -d /t/module ]; then
  # From a folder of the project, and from git, which is downloaded to the cache.
  cp -r /t/module /root/code/web
  modules='web = { path = "web" }'
  note='caravel.web.Note{ path = "/etc/agent-note", text = "ahoy" }'
fi
printf '[dependencies]\n%s\n' "$modules" >/root/code/Caravel.toml
rm -f /root/id3 && ssh-keygen -q -t ed25519 -N '' -f /root/id3
key=$(cut -d' ' -f1,2 /root/id3.pub)
cat >/root/code/init.cvl <<CVL
local c = caravel.core
c.Package{ name = "vsftpd" }
c.User{ name = "dora" }
c.File{ path = "/home/dora/.config", ensure = "directory", owner = "dora" }
c.File{ path = "/home/dora/.config/x", content = "x", owner = "dora" }
c.AuthorizedKey{ user = "dora", key = "$key" }
c.User{ name = "deploy", system = true, home = "/srv/deploy", shell = "/bin/bash" }
-- A user who owns the files, so that restorecon runs as that user.
c.File{ path = "/var/www/owned", ensure = "directory", owner = "dora" }
c.Archive{ path = "/var/www/owned/app", source = "files/app.tar.gz", strip = 1, owner = "dora" }
c.GitRepo{ path = "/var/www/owned/repo", source = "/srv/upstream2", ref = "main", owner = "dora" }
c.SelinuxLabel{ path = "/srv/tree", type = "httpd_sys_content_t" }
c.SelinuxPort{ port = 8097, type = "http_port_t" }
c.SelinuxBoolean{ name = "httpd_use_nfs", value = true }
c.File{ path = "/srv/tree", ensure = "directory" }
c.Archive{ path = "/srv/tree/app", source = "files/app.tar.gz", strip = 1 }
-- The policy has a type of its own for these.
c.File{ path = "/etc/localtime", ensure = "link", target = "../usr/share/zoneinfo/Europe/Oslo" }
c.File{ path = "/etc/motd", content = "ahoy\n" }
c.File{ path = "/etc/cron.daily/agent-daily", content = "#!/bin/sh\n", mode = "0755" }
c.File{ path = "/etc/resolv.agent", content = "x\n" }
c.File{ path = "/etc/systemd/system/agent-tool.service.d", ensure = "directory" }
c.File{ path = "/etc/systemd/system/agent-tool.service.d/a.conf", content = "[Service]\nNice=5\n" }
c.File{ path = "/usr/local/bin/agent-tool", content = "#!/bin/sh\nexec sleep 100000\n", mode = "0755" }
c.File{ path = "/etc/systemd/system/agent-tool.service", content = "[Service]\nExecStart=/usr/local/bin/agent-tool\n" }
c.Service{ name = "agent-tool", ensure = "running" }
c.Exec{ command = "id >/var/tmp/agent-exec", user = "dora", creates = "/var/tmp/agent-exec" }
c.Sysctl{ name = "net.ipv4.tcp_keepalive_intvl", value = 77 }
$note
CVL
git init -q -b main /root/code && git -C /root/code add . && git -C /root/code commit -qm one
# Also for dora. The git of Rocky 8 minds that a repository belongs to somebody else.
git config --system --replace-all safe.directory '*'
is /etc/localtime "$(matchpathcon -n /etc/localtime | cut -d: -f3)"

says "the agent is running" caravel agent install
[ "$(domain caravel-agent)" = unconfined_service_t ] || fail "the agent runs as $(domain caravel-agent)"
labeled /etc/caravel /etc/systemd/system/caravel-agent.service /usr/local/bin/caravel
cat >/etc/caravel/config.toml <<TOML
interval = "5s"
manifest = "init.cvl"
[source]
git = "/root/code"
TOML
done_with() { # WHAT: the last run has it, and nothing failed
  python3 - "$1" <<'PY'
import json, sys
report = open("/var/lib/caravel/report.json").read()
status = json.loads(report)
assert sys.argv[1] in report and '"failed"' not in json.dumps(status.get("resources", []))
assert status["summary"].get("failed", 0) == 0 and status["summary"].get("changed", 0) == 0, status["summary"]
PY
}
systemctl restart caravel-agent
eventually "the agent does not apply everything: $(caravel agent status 2>&1)" done_with agent-tool
made=(/etc/vsftpd /home/dora /var/www/owned /srv/tree /etc/localtime /etc/motd /etc/cron.daily /etc/resolv.agent
  /etc/systemd/system /usr/local/bin /etc/passwd /etc/shadow /etc/group /etc/subuid /etc/sysctl.d $state /etc/caravel)
labeled "${made[@]}"
is /srv/tree/app/index.html httpd_sys_content_t
semanage port -l -C -n | grep -Eq '^http_port_t +tcp +8097$' || fail "no rule for the port"
[ "$(getsebool httpd_use_nfs)" = "httpd_use_nfs --> on" ] || fail "the boolean is off"
is /home/dora/.ssh/authorized_keys ssh_home_t
systemctl is-active --quiet agent-tool || fail "the service does not run"
ssh -i /root/id3 -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o BatchMode=yes dora@127.0.0.1 true ||
  fail "dora cannot log in"
if [ -n "$note" ]; then
  [ "$(cat /etc/agent-note)" = ahoy ] || fail "the module in Rust did nothing"
  labeled /etc/agent-note
  echo "  a module in Rust ok"
fi
echo "  the agent ok, as $(domain caravel-agent)"

# A replacement keeps the type that somebody gave the file.
chcon -t httpd_sys_content_t /etc/motd
sed -i 's/ahoy.n/changed\\n/; s/Oslo/Rome/' /root/code/init.cvl && git -C /root/code commit -qam two
eventually "the agent does not follow" grep -q changed /etc/motd
eventually "the agent does not finish" done_with agent-tool
is /etc/motd httpd_sys_content_t
[ "$(readlink /etc/localtime)" = ../usr/share/zoneinfo/Europe/Rome ] || fail "the link is $(readlink /etc/localtime)"
labeled /etc/localtime
timedatectl show >/dev/null || fail "timedatectl does not work"
restorecon /etc/motd
echo "  replaced files and links ok"
systemctl disable --now --quiet caravel-agent

# Applied by cron, and what the history has put back.
echo "caravel.core.File{ path = '/etc/agent-cron', content = 'cron' }
caravel.core.Service{ name = 'agent-tool', ensure = 'restarted' }" >/root/cron.cvl
echo "* * * * * root /usr/local/bin/caravel apply /root/cron.cvl >/var/tmp/agent-cron 2>&1" >/etc/cron.d/agent-cron
eventually "cron does not apply: $(cat /var/tmp/agent-cron 2>&1)" test -e /etc/agent-cron
rm /etc/cron.d/agent-cron
eventually "the run of cron failed: $(cat /var/tmp/agent-cron)" grep -q "2 changed\|1 unchanged" /var/tmp/agent-cron
sleep 2
labeled /etc/agent-cron $state
echo "caravel.core.File{ path = '/etc/cron.daily', source = 'none', ensure = 'directory', purge = true }" >/root/purge.cvl
mkdir -p /root/none && caravel apply /root/purge.cvl >/dev/null || fail "purge"
sum=$(printf '#!/bin/sh\n' | sha256sum | cut -d' ' -f1)
caravel history restore "$sum" >/dev/null || fail "restoring"
labeled /etc/cron.daily
echo "  cron and history ok"

if [ -d /t/server ]; then
  systemctl disable --now --quiet caravel-server 2>/dev/null || true
  if [ -e /t/server/caravel-server.rpm ]; then
    rpm -U --force /t/server/caravel-server.rpm
  else
    # As the package does it. `mv` would keep the label.
    install -m 755 /t/server/caravel-server /usr/bin/caravel-server
    install -m 644 /t/server/caravel-server.service /usr/lib/systemd/system/caravel-server.service
    sh /t/server/postinstall.sh
  fi
  labeled /usr/bin/caravel-server /usr/lib/systemd/system/caravel-server.service
  says "caravel-server is running" caravel-server init localhost
  echo "  the server runs as $(domain caravel-server)"
  says "9140" ss -ltn
  caravel-server psk show | caravel agent enroll localhost --name vm1 --psk-file - >/dev/null || fail "joining"
  says vm1 caravel-server hosts
  systemctl restart caravel-server
  systemctl enable --now --quiet caravel-agent
  eventually "no report comes in" sh -c "caravel-server hosts | grep 'vm1.*unchanged'"
  labeled /etc/caravel /var/lib/caravel-server /var/lib/caravel
  [ "$(domain caravel-agent)" = unconfined_service_t ] || fail "the agent runs as $(domain caravel-agent)"
  systemctl disable --now --quiet caravel-server caravel-agent
  echo "  the server ok"
fi
# As it was, so that this can run again.
echo "caravel.core.SelinuxPort{ port = 8097, ensure = 'absent' }
caravel.core.SelinuxLabel{ path = '/srv/tree', ensure = 'absent' }
caravel.core.SelinuxBoolean{ name = 'httpd_use_nfs', value = false }" >/root/away.cvl
says "3 changed" caravel apply /root/away.cvl
new=$(denials | tail -n +$((denied + 1)))
[ -z "$new" ] || fail "SELinux refused something: $new"
echo "  nothing was refused"
