#!/usr/bin/env bash
# Runs as root in the virtual machine: what Caravel makes gets the labels that SELinux wants, and
# works. HOW is how to start Caravel: from a shell, or as a service, as the agent is.
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; ausearch --input-logs -m avc -ts recent 2>/dev/null | tail -n 5 >&2 || true; exit 1; }
case ${HOW:=shell} in
  shell) go() { caravel apply "$@"; } ;;
  service) go() { systemd-run --quiet --wait --pipe caravel apply "$@"; } ;;
esac
# expect WANT ARGS...: apply, and require WANT in the output.
expect() {
  local want=$1 out
  shift
  out=$(go "$@" 2>&1) || { echo "$out"; fail "apply $*"; }
  grep -qF -- "$want" <<<"$out" || { echo "$out"; fail "expected '$want' from apply $*"; }
}
# Everything at these paths has the label that the policy has for it.
labeled() {
  local wrong
  wrong=$(find "$@" -print0 | xargs -0 matchpathcon -V | grep -v ' verified\.$' || true)
  [ -z "$wrong" ] || fail "$wrong"
}
eventually() {
  local what=$1
  shift
  for _ in $(seq 90); do "$@" >/dev/null 2>&1 && return; sleep 1; done
  fail "$what"
}

denials() { ausearch --input-logs -m avc 2>/dev/null | grep 'avc:  denied' || true; }
denied=$(denials | wc -l)
# `story.sh` had some, so if there are none, this looks in the wrong place.
[ "$denied" -gt 0 ] || fail "cannot see what SELinux refuses"
[ "$(getenforce)" = Enforcing ] || fail "SELinux does not enforce"
p=/root/labels
rm -rf $p /root/upstream /root/web /var/tmp/ran-*
mkdir -p $p/files/site/css /root/web
cd $p
touch Caravel.toml
echo one >files/site/index.html
echo one >files/site/css/a.css
ln -s index.html files/site/home.html
mkdir -p app/bin && printf '#!/bin/sh\necho app works\n' >app/bin/app && chmod 755 app/bin/app
tar czf files/app.tar.gz app && rm -r app
printf '#!/bin/sh\necho tool works\n' >/root/web/tool
sha=$(sha256sum /root/web/tool | cut -d' ' -f1)
(cd /root/web && exec python3 -m http.server --bind 127.0.0.1 8765 >/dev/null 2>&1) &
web=$!
trap 'kill $web' EXIT
rm -f /root/id && ssh-keygen -q -t ed25519 -N '' -f /root/id
export HOME=/root GIT_CONFIG_GLOBAL=/root/labels.gitconfig
git config --global user.name t
git config --global user.email t@example.org
git init -q -b main /root/upstream
echo from-git >/root/upstream/page.html
git -C /root/upstream add . && git -C /root/upstream commit -qm one

sshd='c.File{
  path = "/etc/ssh/sshd_config.d/10-keys.conf",
  content = "AuthorizedKeysFile .ssh/authorized_keys /etc/ssh/keys/%u\n# " .. version,
  validate = "sshd -t -f %s",
  mode = "0600",
}'
# The sshd of Rocky 8 reads no such folder.
[ -d /etc/ssh/sshd_config.d ] || sshd='c.FileLine{
  path = "/etc/ssh/sshd_config",
  line = "AuthorizedKeysFile .ssh/authorized_keys /etc/ssh/keys/%u",
  match = "^AuthorizedKeysFile",
  validate = "sshd -t -f %s",
}'
cat >all.cvl <<CVL
local c = caravel.core
local version = require("version")
c.Package{name = "httpd"}
c.User{name = "ann"}
c.AuthorizedKey{user = "ann", key = "$(cut -d' ' -f1,2 /root/id.pub)"}
c.File{path = "/home/ann/notes", content = version, owner = "ann"}
c.File{path = "/home/ann/www", ensure = "directory", owner = "ann"}
-- A key folder of root's own, as in /etc/ssh/keys/%u.
c.File{path = "/etc/ssh/keys", ensure = "directory"}
$sshd
c.User{name = "calico"}
c.AuthorizedKey{user = "calico", path = "/etc/ssh/keys/calico", owner = "root", key = "$(cut -d' ' -f1,2 /root/id.pub)"}
c.File{path = "/etc/sudoers.d/ops", content = "%ops ALL=(ALL) ALL\n# " .. version, mode = "0440", validate = "visudo -cf %s"}
c.File{path = "/etc/labels.conf", template = "conf.tmpl", vars = {version = version}}
c.File{path = "/etc/labels.link", ensure = "link", target = "labels.conf"}
c.File{path = "/etc/labels.d", ensure = "directory"}
c.File{path = "/var/log/labels", ensure = "directory"}
c.File{path = "/var/log/labels/app.log", content = version}
c.File{path = "/var/www/html", ensure = "directory", source = "files/site"}
c.File{path = "/var/www/html/version.html", content = version, validate = "test -s %s"}
c.File{path = "/usr/local/bin/labels-tool", source = "http://127.0.0.1:8765/tool", sha256 = "$sha", mode = "0755"}
c.FileLine{path = "/etc/hosts", line = "192.0.2.1 " .. version, match = "^192[.]0[.]2[.]1 "}
c.Archive{path = "/opt/labels-app", source = "files/app.tar.gz", strip = 1}
c.Archive{path = "/var/www/html/app", source = "files/app.tar.gz"}
c.GitRepo{path = "/var/www/html/repo", source = "/root/upstream", ref = "main"}
c.File{path = "/etc/systemd/system/labels.service", content = [[
[Service]
ExecStart=/usr/local/bin/labels-tool
Type=oneshot
RemainAfterExit=yes
[Install]
WantedBy=multi-user.target
]] .. "# " .. version}
c.Service{name = "labels", ensure = "running", enable = true}
c.Timer{name = "labels-timer", command = "/opt/labels-app/bin/app >/var/tmp/ran-timer", schedule = "*:*:0/10"}
c.Cron{name = "labels-cron", command = "/opt/labels-app/bin/app >/var/tmp/ran-cron", schedule = "* * * * *"}
c.Sysctl{name = "net.ipv4.tcp_keepalive_time", value = 1234}
c.File{path = "/etc/yum.repos.d/labels.repo", content = "# " .. version}
c.File{path = "/srv/labels", ensure = "directory"}
c.Mount{path = "/srv/labels", source = "tmpfs", type = "tmpfs", options = {"size=1m"}}
c.File{path = "/srv/labels/in-mount", content = version}
local sshd = c.Service{name = "sshd"}
sshd.reload()
local httpd = c.Service{name = "httpd", ensure = "running"}
httpd.restart()
CVL
echo 'version <%= version %>' >conf.tmpl
made=(/etc/ssh /etc/sudoers.d /etc/labels.conf /etc/labels.link /etc/labels.d /etc/hosts /etc/passwd
  /etc/shadow /etc/fstab /etc/cron.d /etc/sysctl.d /etc/systemd/system /etc/yum.repos.d /var/log/labels
  /home/ann /home/calico /var/www /usr/local/bin /opt/labels-app /srv/labels/in-mount /var/lib/caravel)

for version in one two; do
  echo "return \"$version\"" >version.cvl
  expect " resources: " $p/all.cvl
  labeled "${made[@]}"
done
expect "33 unchanged, 2 changed" $p/all.cvl # the reload and the restart
labeled "${made[@]}"
# What the history puts back.
echo "old $HOW" >/etc/crontab.labels
sum=$(sha256sum /etc/crontab.labels | cut -d' ' -f1)
echo "caravel.core.File{path = '/etc/crontab.labels', ensure = 'absent'}" >$p/gone.cvl
expect "1 changed" $p/gone.cvl
caravel history restore "$sum" >/dev/null || fail "restoring"
labeled /etc/crontab.labels
rm /etc/crontab.labels
echo "  labels ok ($HOW)"

for page in index.html css/a.css version.html repo/page.html app/app/bin/app; do
  curl -sf "http://127.0.0.1/$page" >/dev/null || fail "httpd cannot read $page"
done
for user in ann calico; do
  out=$(ssh -i /root/id -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o BatchMode=yes \
    $user@127.0.0.1 cat /etc/labels.conf 2>&1) || fail "$user cannot log in: $out"
done
[ "$(systemctl show -p Result --value labels)" = success ] || fail "the service does not start"
eventually "the timer does not run" grep -q works /var/tmp/ran-timer
eventually "the cron job does not run" grep -q works /var/tmp/ran-cron
echo "  what was made works ($HOW)"
new=$(denials | tail -n +$((denied + 1)))
[ -z "$new" ] || fail "SELinux refused something: $new"
echo "  nothing was refused ($HOW)"
