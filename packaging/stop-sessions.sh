#!/bin/sh
# Called only on removal. Stop new logins before looking for existing ones.
set -eu
systemctl disable --now yond.service yond-login.socket
# PAM moves each login into a separate scope. Leave the user's other logins alone.
if systemctl is-active --quiet systemd-logind.service; then
  sessions=$(loginctl list-sessions --no-legend --no-pager)
  while read -r session rest; do
    [ -n "$session" ] || continue
    service=$(loginctl show-session "$session" -p Service --value) || continue
    if [ "$service" = yon ]; then
      loginctl terminate-session "$session"
    fi
  done <<SESSIONS
$sessions
SESSIONS
fi
# Also cover logins without pam_systemd and requests still starting.
systemctl kill --signal=TERM 'yond-login@*.service' 2>/dev/null || :
systemctl stop 'yond-login@*.service'
