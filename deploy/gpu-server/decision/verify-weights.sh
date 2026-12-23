#!/usr/bin/env bash
# Re-verify decision against the HF API LFS sha256s (no download).
# up.sh calls this even when weights already exist, so silent
# corruption on the host is caught before serving.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=decision
verify_weights "nvidia/NVIDIA-Nemotron-3.5-Decision-8B-BF16" "decision" 
