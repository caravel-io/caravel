#!/bin/sh
# Before removing it, but not before an upgrade. The data stays in /var/lib/caravel-server.
set -e
case "$1" in
  remove | 0)
    if [ -d /run/systemd/system ]; then
      systemctl stop --quiet caravel-server-upgrade.path || true
      systemctl disable --now --quiet caravel-server.service || true
    fi
    ;;
esac
