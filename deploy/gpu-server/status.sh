#!/usr/bin/env bash
# Container + health status for all services. Exits 0 always (report only).
set -uo pipefail
cd "$(dirname "$0")"
for svc in decision dexter tts omni asr; do
  printf "%-9s " "$svc"
  if podman container exists "spacewalk-$svc" && [ "$(podman container inspect -f '{{.State.Status}}' "spacewalk-$svc" 2>/dev/null)" = "running" ]; then
    if "./$svc/health.sh" >/dev/null 2>&1; then echo "running, healthy"; else echo "running, NOT healthy"; fi
  else
    echo "not running"
  fi
done
