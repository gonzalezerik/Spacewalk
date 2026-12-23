#!/usr/bin/env bash
# Fetch Nemotron 3.5 Decision 8B BF16 (~17 GB) into /data/models/decision,
# then verify every LFS file against the HF API sha256 (same container).
# BF16 is the Ampere (A100) checkpoint; NVFP4 is Blackwell-only.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=decision; PORT=8031; GPU=0
mkdir -p "$MODEL_ROOT/decision"
podman run --rm \
  -v "$MODEL_ROOT/decision:/models" \
  -v "$(pwd)/../verify.py:/verify.py:ro" \
  docker.io/library/python:3.12-slim-bookworm \
  bash -c 'pip install -q --break-system-packages "huggingface_hub" && \
           hf download nvidia/NVIDIA-Nemotron-3.5-Decision-8B-BF16 --local-dir /models && \
           python /verify.py nvidia/NVIDIA-Nemotron-3.5-Decision-8B-BF16 /models'
echo "decision weights verified in $MODEL_ROOT/decision"
