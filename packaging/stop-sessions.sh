#!/bin/sh
# Called only on removal. Stop new logins before looking for existing ones.
set -eu
# sudo stays in the login scope. Killing it would interrupt the package manager.
session=$(sed -n 's|.*/session-\([^/]*\)\.scope.*|\1|p' /proc/self/cgroup | head -n1)
if grep -q '/yond-login@.*\.service' /proc/self/cgroup ||
   { [ -n "$session" ] && [ "$(loginctl show-session "$session" -p Service --value)" = yon ]; }; then
  echo 'Remove yon from another login or the local console.' >&2
  exit 1
fi
[ "${1:-}" != --check ] || exit 0
systemctl disable --now yond.service yond-login.socket
# PAM moves each login into a separate scope. Leave the user's other logins alone.
if systemctl is-active --quiet systemd-logind.service; then
  sessions=$(loginctl list-sessions --no-legend --no-pager)
  while read -r session rest; do
    [ -n "$session" ] || continue
    service=$(loginctl show-session "$session" -p Service --value) || continue
    if [ "$service" = yon ]; then
      if ! loginctl terminate-session "$session"; then
        # The session may have ended since the listing.
        [ "$(loginctl show-session "$session" -p Service --value)" != yon ] || exit 1
      fi
    fi
  done <<SESSIONS
$sessions
SESSIONS
fi
# Also cover logins without pam_systemd and requests still starting.
systemctl kill --signal=TERM 'yond-login@*.service' 2>/dev/null || :
systemctl stop 'yond-login@*.service'
