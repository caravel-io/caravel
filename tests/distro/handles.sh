#!/usr/bin/env bash
# Runs as root inside a systemd test container: what handles say, and `get`, for what needs a real system.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
P='local C = caravel.core
local now = os.time()
'
ok() { run "$1" "$P$2" "${@:3}"; ! grep -q '^failed' <<<"$out" || { echo "$out"; fail "a wrong value"; }; }

cat >/etc/systemd/system/sleeper.service <<'EOF'
[Service]
ExecStart=/bin/sleep infinity
[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
ok "Service sleeper" 'local s = C.Service{ name = "sleeper", ensure = "running" }
assert(s.pid > 0 and math.abs(s.since - now) < 60, s.since)
local first, pid = s.since, s.pid
local got = C.Service.get{ name = "sleeper" }
assert(got.pid == pid and got.ensure == "running" and got.enable == false)
C.Exec{ command = "sleep 1.1; systemctl restart sleeper" }
assert(s.pid ~= pid and got.pid == s.pid and s.since > first, s.since)
C.Exec{ command = "systemctl stop sleeper" }
assert(s.since == nil and s.pid == nil and got.ensure == "stopped")'
run "Service.get: sleepless does not exist" 'caravel.core.Service.get{ name = "sleepless" }'
rm /etc/systemd/system/sleeper.service; systemctl daemon-reload
echo "  Service ok"

ok "Timer tock" 'local t = C.Timer{ name = "tock", command = "true", schedule = "daily" }
assert(t.path == "/etc/systemd/system/tock.timer")
assert(t.next > now and t.next <= now + 90000 and t.last == nil, t.next)
C.Exec{ command = "sed -i s/OnCalendar=.*/OnCalendar=*:*:0\\\\/1/ /etc/systemd/system/tock.timer; systemctl daemon-reload; systemctl restart tock.timer; sleep 3" }
local got = C.Timer.get{ name = "tock" }
assert(got.last >= now and t.last >= now, got.last)
C.Timer{ name = "tock", ensure = "absent" }
assert(t.next == nil and t.ensure == "absent")'
run "Timer.get: tock does not exist" 'caravel.core.Timer.get{ name = "tock" }'
echo "  Timer ok"

ok "Mount /srv/ram" 'C.File{ path = "/srv/ram", ensure = "directory" }
local m = C.Mount{ path = "/srv/ram", source = "tmpfs", type = "tmpfs", options = { "size=1m" } }
assert(m.size == 1048576 and m.free == m.size, m.size)
C.Exec{ command = "head -c 500000 /dev/zero > /srv/ram/f" }
local got = C.Mount.get{ path = "/srv/ram" }
assert(got.mounted and got.type == "tmpfs" and got.free == m.free and m.free < 600000, m.free)
C.Mount{ path = "/srv/ram", ensure = "absent" }
assert(m.size == nil and m.mounted == false)'
run "Mount.get: /srv/ram does not exist" 'caravel.core.Mount.get{ path = "/srv/ram" }'
echo "  Mount ok"

key='ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKHEKK2dKyvCaIUGUgdmJPc7mCLUU5VYrAgMV2Qi9XUv'
userdel -r handy 2>/dev/null || true
ok "User handy" 'local u = C.User{ name = "handy" }
assert(u.uid > 0 and u.gid > 0 and C.User.get{ name = "handy" }.home == u.home)
assert(C.Group.get{ name = u.group }.gid == u.gid)
local found, why = pcall(C.AuthorizedKey.get, { user = "handy" })
assert(not found and string.find(tostring(why), "handy does not exist", 1, true), why)
local k = C.AuthorizedKey{ user = "handy", key = "'"$key"' one" }
assert(#k.keys == 1 and k.keys[1] == "'"$key"' one", k.keys[1])
C.Exec{ command = "echo \"# a comment\" >> /home/handy/.ssh/authorized_keys" }
local got = C.AuthorizedKey.get{ user = "handy" }
assert(#got.keys == 1 and got.path == "/home/handy/.ssh/authorized_keys")'
userdel -r handy 2>/dev/null
echo "  User, Group and AuthorizedKey ok"

ok "0 resources" 'local s = C.Sysctl.get{ name = "kernel.ostype" }
assert(s.value == "Linux", s.value)
local p = C.Package.get{ name = "bash" }
assert(p.version and p.ensure == "present")
assert(C.File.get{ path = "/etc/passwd" }.owner == "root")'
run "Sysctl.get: kernel.nonsense does not exist" 'caravel.core.Sysctl.get{ name = "kernel.nonsense" }'
run "Package.get: no-such-thing does not exist" 'caravel.core.Package.get{ name = "no-such-thing" }'
run "Cron.get: none does not exist" 'caravel.core.Cron.get{ name = "none" }'
run "PackageRepo.get: none does not exist" 'caravel.core.PackageRepo.get{ name = "none" }'
run "Archive.get: /etc does not exist" 'caravel.core.Archive.get{ path = "/etc" }'
run "GitRepo.get: /etc is not a git checkout" 'caravel.core.GitRepo.get{ path = "/etc" }'
run "SelinuxBoolean needs SELinux" 'caravel.core.SelinuxBoolean.get{ name = "x" }'
run "SelinuxLabel needs SELinux" 'caravel.core.SelinuxLabel.get{ path = "/srv/x" }'
run "SelinuxPort needs SELinux" 'caravel.core.SelinuxPort.get{ port = 80 }'
echo "  get ok"

# In a check, nobody can tell what is missing only because nothing was changed.
ok "would change" 'C.User{ name = "later" }
local u = C.User.get{ name = "later" }
assert(u.uid == nil and u.home == "(unknown)" and u.name == "later", u.home)
assert(C.Package.get{ name = "no-such-thing" }.version == "(unknown)")' --check
echo "  check ok"
