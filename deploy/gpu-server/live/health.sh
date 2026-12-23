#!/usr/bin/env bash
set -euo pipefail
curl -fsS --max-time 5 http://127.0.0.1:8036/health >/dev/null && echo "healthy: live"
