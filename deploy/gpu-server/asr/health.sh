#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=asr; PORT=8035; GPU=0
curl -fsS --max-time 10 "http://127.0.0.1:${PORT}/health"
