#!/usr/bin/env bash
# Qwen3.5-35B-A3B GPTQ Int4 (about 23 GB) into /data/models/qwen35-35b-a3b-gptq, then
# verify every LFS file against the HF API sha256 (same container).
# Repo verified via HF api 2026-12-21.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=live
mkdir -p "$MODEL_ROOT/qwen35-35b-a3b-gptq"
podman run --rm \
  -v "$MODEL_ROOT/qwen35-35b-a3b-gptq:/models" \
  -v "$(pwd)/../verify.py:/verify.py:ro" \
  docker.io/library/python:3.12-slim-bookworm \
  bash -c 'pip install -q --break-system-packages "huggingface_hub" && \
           hf download Qwen/Qwen3.5-35B-A3B-GPTQ-Int4 --local-dir /models && \
           python /verify.py Qwen/Qwen3.5-35B-A3B-GPTQ-Int4 /models'
echo "qwen35-35b-a3b-gptq weights verified in $MODEL_ROOT/qwen35-35b-a3b-gptq"
