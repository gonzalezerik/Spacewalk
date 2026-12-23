#!/usr/bin/env bash
# Qwen3-TTS-12Hz-0.6B-CustomVoice, port 8033.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=tts; PORT=8033; GPU=${GPU:-0}
podman build -t "$(image_name)" -f Containerfile .
remove_container
podman run -d --restart=no --name "$(container_name)" \
  --device "nvidia.com/gpu=${GPU}" --shm-size=2g \
  -p "127.0.0.1:${PORT}:${PORT}" \
  -v "${MODEL_ROOT}/qwen3-tts:/models:ro" \
  "$(image_name)"
