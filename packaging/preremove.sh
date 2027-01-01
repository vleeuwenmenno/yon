#!/bin/sh
# Debian and Fedora also call this before an upgrade, and say so.
case "${1:-remove}" in
  upgrade | failed-upgrade | deconfigure | 1) ;;
  *)
    if [ -d /run/systemd/system ]; then
      /usr/lib/yon/stop-sessions
    fi
    ;;
esac
