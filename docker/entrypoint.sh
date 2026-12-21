#!/bin/sh
# Apply PUID/PGID/UMASK (linuxserver.io convention), fix /config ownership, drop privileges.
set -eu

PUID="${PUID:-1000}"
PGID="${PGID:-1000}"
umask "${UMASK:-002}"

if [ "$(id -u)" = "0" ]; then
  if [ "$(id -g fanfarr)" != "$PGID" ]; then
    groupmod -o -g "$PGID" fanfarr
  fi
  if [ "$(id -u fanfarr)" != "$PUID" ]; then
    usermod -o -u "$PUID" fanfarr
  fi
  mkdir -p /config/bin
  # Only /config is ours to fix; /data permissions belong to the user's setup.
  if [ "$(stat -c %u /config)" != "$PUID" ]; then
    chown -R fanfarr:fanfarr /config
  fi
  exec setpriv --reuid="$PUID" --regid="$PGID" --init-groups "$@"
fi

exec "$@"
