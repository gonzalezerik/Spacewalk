#!/usr/bin/env bash
# Re-verify dexter against the HF API LFS sha256s (no download).
# up.sh calls this even when weights already exist, so silent
# corruption on the host is caught before serving.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=dexter
verify_weights "SteelmanLabs/Dexter-1-0.8B" "dexter" 
