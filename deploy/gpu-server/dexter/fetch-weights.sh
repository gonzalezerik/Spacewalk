#!/usr/bin/env bash
# Pre-seed Dexter-1 0.8B weights into /data/models/dexter as an HF cache
# (default hf download layout, matching HF_HOME in run.sh), then verify
# every LFS file against the HF API sha256 (same container). HF repo id
# verified via api 2026-12-21. dexter-server also auto-downloads on
# first run if the cache is empty.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=dexter; PORT=8032; GPU=0
mkdir -p "$MODEL_ROOT/dexter"
podman run --rm \
  -v "$MODEL_ROOT/dexter:/hf-home" -e HF_HOME=/hf-home \
  -v "$(pwd)/../verify.py:/verify.py:ro" \
  docker.io/library/python:3.12-slim-bookworm \
  bash -c 'pip install -q --break-system-packages "huggingface_hub" && \
           hf download SteelmanLabs/Dexter-1-0.8B && \
           python /verify.py SteelmanLabs/Dexter-1-0.8B /hf-home'
echo "dexter weights (HF cache) verified in $MODEL_ROOT/dexter"
