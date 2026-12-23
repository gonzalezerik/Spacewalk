#!/usr/bin/env bash
# Re-verify minicpm-o against the HF API LFS sha256s (no download).
# up.sh calls this even when weights already exist, so silent
# corruption on the host is caught before serving.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=omni
verify_weights "openbmb/MiniCPM-o-4_5-gguf" "minicpm-o" --include "MiniCPM-o-4_5-Q4_K_M.gguf" --include "audio/*" --include "tts/*" --include "token2wav-gguf/*" --include "vision/MiniCPM-o-4_5-vision-F16.gguf"
