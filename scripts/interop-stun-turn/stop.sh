#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
#
# Stop the coturn interop container started by run.sh and verify that the
# temporary UDP test ports (19585/19586/19587/19595/19596) are free again.
# Never touches any other process (e.g. an existing turnserver on 3480 or
# services on 9585/9586).
set -euo pipefail

CONTAINER="${SGLINK_COTURN_CONTAINER:-sglink-coturn-interop}"
PORTS="${SGLINK_INTEROP_PORTS:-19585 19586 19587 19595 19596}"

if docker rm -f "$CONTAINER" >/dev/null 2>&1; then
  echo "removed container $CONTAINER"
else
  echo "no container named $CONTAINER (already removed?)"
fi
sleep 1

left=0
for p in $PORTS; do
  owners="$(lsof -nP -iUDP:"$p" 2>/dev/null | tail -n +2 || true)"
  if [ -n "$owners" ]; then
    echo "STILL LISTENING on UDP $p:" >&2
    echo "$owners" >&2
    left=1
  fi
done
if [ "$left" = "0" ]; then
  echo "ports $PORTS are free"
else
  echo "some test ports are still in use (by processes this script did not start); not killing them" >&2
  exit 1
fi
