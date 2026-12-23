#!/usr/bin/env bash
# Dexter-1 0.8B grounding, PyTorch server, port 8032.
# Weights: dexter-server downloads SteelmanLabs/Dexter-1-0.8B via
# huggingface_hub; HF_HOME is mounted at /hf-home so fetch-weights.sh
# pre-seeds the same cache layout the server reads.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=dexter; PORT=8032; GPU=${GPU:-0}
podman build -t "$(image_name)" -f Containerfile .
remove_container
podman run -d --restart=no --name "$(container_name)" \
  --device "nvidia.com/gpu=${GPU}" --shm-size=2g \
  -p "127.0.0.1:${PORT}:${PORT}" \
  -v "${MODEL_ROOT}/dexter:/hf-home" \
  "$(image_name)"
