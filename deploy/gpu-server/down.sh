#!/usr/bin/env bash
# Stop all model services (containers only; weights/images are kept).
set -euo pipefail
cd "$(dirname "$0")"
for svc in decision dexter tts omni asr live; do
  echo "=== $svc ==="
  podman rm -f "spacewalk-$svc" >/dev/null 2>&1 || echo "not running: spacewalk-$svc"
done
echo "all services stopped"
