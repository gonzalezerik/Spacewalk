#!/usr/bin/env bash
# MiniCPM-o 4.5 Q4_K_M set (~8.3 GB) from the official GGUF repo
# openbmb/MiniCPM-o-4_5-gguf into /data/models/minicpm-o, then verify
# every downloaded LFS file against the HF API sha256 (same container).
# File list verified via HF api 2026-12-21. Q4 quantizes only the LLM;
# audio/TTS/vision modules are F16 GGUFs loaded separately by
# llama-omni-server. Verification is restricted to the download set.
# Two downloads: the top-level main gguf must go as a positional
# filename - as an --include pattern hf download silently skipped it
#; subdir includes work as a second call.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=omni; PORT=8034; GPU=2
mkdir -p "$MODEL_ROOT/minicpm-o"
podman run --rm \
  -v "$MODEL_ROOT/minicpm-o:/models" \
  -v "$(pwd)/../verify.py:/verify.py:ro" \
  docker.io/library/python:3.12-slim-bookworm \
  bash -c 'pip install -q --break-system-packages "huggingface_hub" && \
           hf download openbmb/MiniCPM-o-4_5-gguf MiniCPM-o-4_5-Q4_K_M.gguf --local-dir /models && \
           hf download openbmb/MiniCPM-o-4_5-gguf \
             --include "audio/*" "tts/*" "token2wav-gguf/*" "vision/MiniCPM-o-4_5-vision-F16.gguf" \
             --local-dir /models && \
           python /verify.py openbmb/MiniCPM-o-4_5-gguf /models \
             --include "MiniCPM-o-4_5-Q4_K_M.gguf" --include "audio/*" \
             --include "tts/*" --include "token2wav-gguf/*" \
             --include "vision/MiniCPM-o-4_5-vision-F16.gguf"'
echo "minicpm-o weights verified in $MODEL_ROOT/minicpm-o"
