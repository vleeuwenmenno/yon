#!/bin/sh
# After installing and after upgrading.
systemd-sysusers yon.conf
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload
  # Does nothing if it was not running. Sessions run on; clients come back by themselves.
  systemctl try-restart yond.service
fi
if ! grep -q '^listen' /etc/yon/yond.toml; then
  echo 'To let others connect: set listen in /etc/yon/yond.toml, then systemctl enable --now yond'
fi
