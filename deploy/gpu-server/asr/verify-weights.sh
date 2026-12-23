#!/usr/bin/env bash
# Re-verify qwen3-asr-1.7b against the HF API LFS sha256s (no download).
# up.sh calls this even when weights already exist, so silent
# corruption on the host is caught before serving.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=asr
verify_weights "Qwen/Qwen3-ASR-1.7B-hf" "qwen3-asr-1.7b" 
