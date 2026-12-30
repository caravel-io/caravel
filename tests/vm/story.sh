#!/usr/bin/env bash
# Runs as root in the virtual machine: the example of docs/src/guide/selinux.md. A website in
# /srv/site on port 8081 does not work, then a manifest makes it work.
#
#   story.sh before     until everything works
#   story.sh after      after a restart, and taking it back
set -euo pipefail
umask 022
fail() { echo "FAIL: $*" >&2; exit 1; }
shows() { sed 's/^/    | /' <<<"$1"; }
# run WANT MANIFEST: apply it, show what it prints, and require WANT in it.
run() {
  local out
  out=$(caravel apply $2 2>&1) || true
  shows "$out"
  # What failed is in the same line as "0 changed".
  case $1 in *changed*) ! grep -q "^failed: " <<<"$out" || fail "something failed in $2" ;; esac
  grep -qF -- "$1" <<<"$out" || fail "expected '$1' from $2"
}
gives() { # STATUS PATH
  local got
  got=$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:8081$2") || true
  [ "$got" = "$1" ] || fail "expected $1 for $2, got $got"
}
policy() {
  sha256sum /etc/selinux/targeted/policy/policy.*
  # A file that had rules keeps a comment.
  grep -hv '^#' /etc/selinux/targeted/contexts/files/file_contexts{,.homedirs,.local,.subs} | grep . | sha256sum
  getsebool -a
}
[ "$(getenforce)" = Enforcing ] || fail "SELinux does not enforce"
p=/root/story

if [ "$1" = before ]; then
  rm -rf $p /srv/site && mkdir -p $p/files && cd $p
  rm -f /etc/nginx/conf.d/site.conf
  systemctl stop httpd 2>/dev/null || true
  # The program behind the web server.
  mkdir -p /opt/backend && echo "from the backend" >/opt/backend/hello
  cat >/etc/systemd/system/backend.service <<'UNIT'
[Service]
WorkingDirectory=/opt/backend
ExecStart=/usr/bin/python3 -m http.server --bind 127.0.0.1 5123
[Install]
WantedBy=multi-user.target
UNIT
  systemctl daemon-reload && systemctl enable --now --quiet backend

  cat >files/site.conf <<'CONF'
server {
  listen 8081;
  root /srv/site;
  location /api/ {
    proxy_pass http://127.0.0.1:5123/;
  }
}
CONF
  cat >site.cvl <<'CVL'
caravel.core.Package{ name = "nginx" }

caravel.core.File{ path = "/srv/site", ensure = "directory" }
caravel.core.File{ path = "/srv/site/index.html", content = "It works\n" }
caravel.core.File{ path = "/etc/nginx/conf.d/site.conf", source = "files/site.conf" }

caravel.core.Service{ name = "nginx", ensure = "running", enable = true }
CVL
  cat >selinux.cvl <<'CVL'
if facts.system.selinux ~= "disabled" then
  caravel.core.Package{ name = "policycoreutils-python-utils" }
  caravel.core.SelinuxPort{ port = 8081, type = "http_port_t" }
  caravel.core.SelinuxLabel{ path = "/srv/site", type = "httpd_sys_content_t" }
  caravel.core.SelinuxBoolean{ name = "httpd_can_network_connect", value = true }
end
CVL
  { cat selinux.cvl; echo; cat site.cvl; } >all.cvl
  cat >away.cvl <<'CVL'
caravel.core.Service{ name = "nginx", ensure = "stopped", enable = false }
caravel.core.File{ path = "/etc/nginx/conf.d/site.conf", ensure = "absent" }
caravel.core.SelinuxPort{ port = 8081, ensure = "absent" }
caravel.core.SelinuxLabel{ path = "/srv/site", ensure = "absent" }
caravel.core.SelinuxBoolean{ name = "httpd_can_network_connect", value = false }
CVL
  # Have the policy compiled here once. That puts its parts in another order than in the image, without a
  # difference that `sediff` finds. `semodule -B` does nothing on Rocky 10 when no rule changed.
  semanage port -a -t http_port_t -p tcp 8099 && semanage port -d -p tcp 8099
  policy >$p/policy.before

  # The image of Rocky 10 has it because of another package. This makes it one that is wanted itself.
  echo 'caravel.core.Package{ name = "policycoreutils-python-utils" }' >package.cvl
  run "1 resource" package.cvl

  echo "  without rules, nginx may not use the port"
  run "failed: Service nginx" site.cvl
  journalctl -u nginx --no-pager -n 20 | grep -q 'bind() to 0.0.0.0:8081 failed (13: Permission denied)' ||
    fail "nginx failed for another reason"
  shows "$(ausearch --input-logs -m avc -c nginx -ts recent | grep 'denied.*name_bind' | tail -n 1)"

  echo "  with only the port, it may not read the files, nor reach the backend"
  setenforce 0 # nothing else is wrong: with SELinux only warning, it all works
  systemctl restart nginx
  gives 200 /
  gives 200 /api/hello
  systemctl stop nginx
  setenforce 1
  echo 'caravel.core.SelinuxPort{ port = 8081, type = "http_port_t" }' >port.cvl
  run "SelinuxPort 8081/tcp (created)" port.cvl
  run "Service nginx (started)" site.cvl
  gives 403 /
  gives 502 /api/hello
  shows "$(ausearch --input-logs -m avc -c nginx -ts recent | grep 'denied.*tclass=file' | tail -n 1)"
  shows "$(ausearch --input-logs -m avc -c nginx -ts recent | grep 'denied.*name_connect' | tail -n 1 | audit2why)"

  echo "  with all of the rules, everything works"
  run "would change" "all.cvl --check"
  run "2 changed" all.cvl
  gives 200 /
  gives 200 /api/hello
  run "0 changed" all.cvl
  exit
fi

cd $p
echo "  after a restart, it still works"
for _ in $(seq 60); do systemctl is-active --quiet nginx && systemctl is-active --quiet backend && break; sleep 1; done
gives 200 /
gives 200 /api/hello
run "0 changed" all.cvl
echo "  taking it back"
run "changed" away.cvl
run "0 changed" away.cvl
policy | diff $p/policy.before - || fail "the policy is not as it was"
[ "$(stat -c %C /srv/site/index.html | cut -d: -f3)" = var_t ] || fail "the files kept their type"
systemctl disable --now --quiet backend
rm -r /srv/site /opt/backend /etc/systemd/system/backend.service
systemctl daemon-reload
