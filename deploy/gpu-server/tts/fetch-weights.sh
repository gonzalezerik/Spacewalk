#!/usr/bin/env bash
# Qwen3-TTS-12Hz-0.6B-CustomVoice (~1.8 GB) into /data/models/qwen3-tts,
# then verify every LFS file against the HF API sha256 (same container).
# Repo existence verified via HF api 2026-12-21.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=tts; PORT=8033; GPU=0
mkdir -p "$MODEL_ROOT/qwen3-tts"
podman run --rm \
  -v "$MODEL_ROOT/qwen3-tts:/models" \
  -v "$(pwd)/../verify.py:/verify.py:ro" \
  docker.io/library/python:3.12-slim-bookworm \
  bash -c 'pip install -q --break-system-packages "huggingface_hub" && \
           hf download Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice --local-dir /models && \
           python /verify.py Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice /models'
echo "qwen3-tts weights verified in $MODEL_ROOT/qwen3-tts"
