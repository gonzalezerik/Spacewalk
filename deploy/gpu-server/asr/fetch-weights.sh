#!/usr/bin/env bash
# Qwen3-ASR 1.7B into /data/models/qwen3-asr-1.7b, then
# verify every LFS file against the HF API sha256 (same container).
# Repo verified via HF api 2026-12-21.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=asr; PORT=8035; GPU=0
mkdir -p "$MODEL_ROOT/qwen3-asr-1.7b"
podman run --rm \
  -v "$MODEL_ROOT/qwen3-asr-1.7b:/models" \
  -v "$(pwd)/../verify.py:/verify.py:ro" \
  docker.io/library/python:3.12-slim-bookworm \
  bash -c 'pip install -q --break-system-packages "huggingface_hub" && \
           hf download Qwen/Qwen3-ASR-1.7B-hf --local-dir /models && \
           python /verify.py Qwen/Qwen3-ASR-1.7B-hf /models'
echo "qwen3-asr-1.7b weights verified in $MODEL_ROOT/qwen3-asr-1.7b"
