#!/usr/bin/env bash
# The server has no /health route (only POST /realtime/sd). Probe it with
# an empty JSON body: a live server rejects the invalid offer with 400;
# a dead one refuses the connection. LISTEN override matches run.sh.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=server; PORT=18080
LISTEN="${LISTEN:-127.0.0.1:18080}"
code="$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 -X POST \
  -H 'Content-Type: application/json' --data '{}' "http://${LISTEN}/realtime/sd" || true)"
if [ "$code" = "400" ]; then
  echo "healthy: http://${LISTEN}/realtime/sd (400 on empty offer)"
else
  echo "not healthy: http://${LISTEN}/realtime/sd returned '${code}' (want 400)" >&2
  exit 1
fi
