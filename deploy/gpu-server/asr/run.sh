#!/usr/bin/env bash
# Qwen3-ASR 1.7B, port 8035.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=asr; PORT=8035; GPU=${GPU:-0}
podman build -t "$(image_name)" -f Containerfile .
remove_container
podman run -d --restart=no --name "$(container_name)" \
  --device "nvidia.com/gpu=${GPU}" --shm-size=2g \
  -p "127.0.0.1:${PORT}:${PORT}" \
  -v "${MODEL_ROOT}/qwen3-asr-1.7b:/models:ro" \
  "$(image_name)"
