#!/usr/bin/env bash
# Qwen3.5-35B-A3B (official GPTQ Int4), port 8036: follows the
# live video, plans, and aims. Uses SGLang streaming sessions, which need a
# nightly from 2026-12-21 or later. Takes about 37 GB, so the card must
# be free. Set GPU to choose the card.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=live; PORT=8036; GPU=${GPU:-1}
IMAGE="${IMAGE:-docker.io/lmsysorg/sglang-nightly:nightly-dev-20261222-7785ceed}"
remove_container
used="$(nvidia-smi -i "$GPU" --query-gpu=memory.used --format=csv,noheader,nounits)"
if [ "$used" -gt 2000 ]; then
  echo "GPU $GPU is in use (${used} MiB); free it before starting the live model" >&2
  exit 1
fi
podman run -d --restart=no --name "$(container_name)" \
  --device "nvidia.com/gpu=${GPU}" --ipc host --security-opt label=disable \
  -p "127.0.0.1:${PORT}:${PORT}" \
  -v "${MODEL_ROOT}/qwen35-35b-a3b-gptq:/model:ro" \
  --entrypoint python3 "$IMAGE" -m sglang.launch_server \
  --model-path /model --host 0.0.0.0 --port "$PORT" --dtype auto \
  --mem-fraction-static 0.85 --context-length 65536 --max-running-requests 4 \
  --enable-streaming-session --disable-overlap-schedule \
  --mamba-radix-cache-strategy extra_buffer
