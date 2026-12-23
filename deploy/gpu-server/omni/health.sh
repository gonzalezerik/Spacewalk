#!/usr/bin/env bash
# llama-omni-server exposes GET /health (upstream HTTP API guide).
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=omni; PORT=8034; GPU=2
curl -fsS --max-time 10 "http://127.0.0.1:${PORT}/health"
