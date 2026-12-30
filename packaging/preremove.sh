#!/bin/sh
# Debian and Fedora also call this before an upgrade, and say so.
case "${1:-remove}" in
  upgrade | failed-upgrade | deconfigure | 1) ;;
  *)
    if [ -d /run/systemd/system ]; then
      systemctl disable --now yond.service yond-login.socket
    fi
    ;;
esac
