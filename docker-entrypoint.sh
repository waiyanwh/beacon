#!/bin/sh
# Runs as root only long enough to make the data folder writable for the
# unprivileged "beacon" user (a bind-mounted ./data starts out owned by root).
set -e
if [ "$(id -u)" = "0" ]; then
  mkdir -p "${BEACON_DATA:-/data}"
  if [ "$(stat -c %u "${BEACON_DATA:-/data}")" != "1000" ]; then
    chown -R 1000:1000 "${BEACON_DATA:-/data}"
  fi
  exec su-exec beacon "$@"
fi
exec "$@"
