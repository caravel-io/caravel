#!/usr/bin/env bash
# Runs as root inside a test container, where there is no SELinux: the messages of its resources.
# What they do is tested in a virtual machine, by tests/vm/selinux.sh.
set -euo pipefail
umask 022
. "${BASH_SOURCE%/*}/lib.sh"
if [ -e /sys/fs/selinux/enforce ]; then
  echo "  skipped: this container has the SELinux of its host"
  exit
fi
label="caravel.core.SelinuxLabel{path='/srv/site', type='httpd_sys_content_t'}"
port="caravel.core.SelinuxPort{port=8081, type='http_port_t'}"
boolean="caravel.core.SelinuxBoolean{name='httpd_can_network_connect', value=true}"
for mode in "" --check; do
  run "SelinuxLabel needs SELinux, which is not enabled on this system" "$label" $mode
  run "SelinuxPort needs SELinux, which is not enabled on this system" "$port" $mode
  run "SelinuxBoolean needs SELinux, which is not enabled on this system" "$boolean" $mode
done
# What the message says to do.
run "1 changed" "if facts.system.selinux ~= 'disabled' then $label $port $boolean end
  caravel.core.File{path='/tmp/no-selinux'}"
rm -f /tmp/no-selinux
echo "  messages without SELinux ok"
