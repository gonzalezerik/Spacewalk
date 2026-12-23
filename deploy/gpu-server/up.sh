#!/usr/bin/env bash
# Start all model services, in order.
# Uses rootless podman. Fetches weights only when the weights
# dir is missing/empty (fetch verifies), and re-verifies weights against
# the HF API sha256s even when they already exist, then builds, starts
# and health-waits each service. Omni is special: fetch also runs when
# the main gguf is missing even if subdir weights already downloaded.
# Usage: [MODEL_ROOT=/data/models] ./up.sh [service ...]   (default: all)
set -euo pipefail
cd "$(dirname "$0")"
SERVICES=(decision tts asr live)
if [ "$#" -gt 0 ]; then SERVICES=("$@"); fi

weights_needed() {  # $1 = weights subdir
  [ -d "${MODEL_ROOT:-/data/models}/$1" ] && [ -n "$(ls -A "${MODEL_ROOT:-/data/models}/$1" 2>/dev/null)" ]
}

# Omni: the main gguf (not just a non-empty dir) must be present; a
# partial download of only the subdirs must trigger a re-fetch.
omni_weights_needed() {
  [ -s "${MODEL_ROOT:-/data/models}/minicpm-o/MiniCPM-o-4_5-Q4_K_M.gguf" ]
}

for svc in "${SERVICES[@]}"; do
  echo "=== $svc ==="
  case "$svc" in
    decision) if weights_needed decision; then ./decision/verify-weights.sh; else ./decision/fetch-weights.sh; fi ;;
    dexter)   if weights_needed dexter; then ./dexter/verify-weights.sh; else ./dexter/fetch-weights.sh; fi ;;
    tts)      if weights_needed qwen3-tts; then ./tts/verify-weights.sh; else ./tts/fetch-weights.sh; fi ;;
    omni)     if omni_weights_needed; then ./omni/verify-weights.sh; else ./omni/fetch-weights.sh; fi ;;
    live)     if weights_needed qwen35-35b-a3b-gptq; then ./live/verify-weights.sh; else ./live/fetch-weights.sh; fi ;;
    asr)      if weights_needed qwen3-asr-1.7b; then ./asr/verify-weights.sh; else ./asr/fetch-weights.sh; fi ;;
    *) echo "unknown service: $svc" >&2; exit 1 ;;
  esac
  "./$svc/run.sh"
  # Health-wait via the service health.sh in a retry loop (vLLM/omni load slowly).
  # Fail fast if the container has already exited (e.g. import crash at
  # start) instead of polling for the full 600 s. Dexter health is only
  # a TCP check, so it passes before weights load.
  deadline=$((SECONDS + 600))
  while ! "./$svc/health.sh" >/dev/null 2>&1; do
    state="$(podman container inspect -f '{{.State.Status}}' "spacewalk-$svc" 2>/dev/null || echo missing)"
    if [ "$state" != "running" ]; then
      echo "FAILED: spacewalk-$svc exited (state: $state) before becoming healthy" >&2
      podman logs --tail 50 "spacewalk-$svc" >&2 || true
      exit 1
    fi
    if [ "$SECONDS" -ge "$deadline" ]; then
      echo "FAILED: $svc not healthy after 600s" >&2
      podman logs --tail 50 "spacewalk-$svc" >&2 || true
      exit 1
    fi
    sleep 10
  done
  echo "up: $svc"
done
echo "all requested services up"
