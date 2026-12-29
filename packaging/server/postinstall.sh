#!/bin/sh
# After installing or upgrading. `caravel-server init` does the rest, once.
set -e
if ! getent passwd caravel-server >/dev/null; then
  useradd --system --user-group --no-create-home --home-dir /var/lib/caravel-server \
    --shell /usr/sbin/nologin --comment "Caravel server" caravel-server
fi
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  # Only if it runs, so not after the first installation.
  systemctl try-restart caravel-server.service
fi
