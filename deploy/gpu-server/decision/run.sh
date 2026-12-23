#!/usr/bin/env bash
# Nemotron 3.5 Decision 8B, BF16, vLLM, port 8031.
# Image tag verified via Docker Hub API (200) 2026-12-21, amd64 digest
# sha256:63551efc48aedc623bfc6e9fbb99a5d6a4db385aed8e50b10a5f425b5af51979.
# The image entrypoint is already `vllm serve` (upstream model-card recipe
# passes the model path as the first argument), so do not add `serve`.
# --gpu-memory-utilization 0.6 leaves room for Dexter + TTS on the same A100.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=decision; PORT=8031; GPU=${GPU:-0}
remove_container
podman run -d --restart=no --name "$(container_name)" \
  --device "nvidia.com/gpu=${GPU}" --shm-size=2g \
  -p "127.0.0.1:${PORT}:${PORT}" \
  -v "${MODEL_ROOT}/decision:/models:ro" \
  docker.io/vllm/vllm-openai:nemotron-3.5-decision-8b \
  /models --host 0.0.0.0 --port "$PORT" \
    --max-model-len 32768 --max-num-batched-tokens 32768 \
    --gpu-memory-utilization 0.6
