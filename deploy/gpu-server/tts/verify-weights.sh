#!/usr/bin/env bash
# Re-verify qwen3-tts against the HF API LFS sha256s (no download).
# up.sh calls this even when weights already exist, so silent
# corruption on the host is caught before serving.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=tts
verify_weights "Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice" "qwen3-tts" 
