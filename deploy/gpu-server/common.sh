# Shared helpers for the deploy scripts. Source from a service dir,
# then set SERVICE, PORT, GPU (in that order; container/image names are
# derived lazily so they see the final SERVICE value).
set -euo pipefail
# Set TMPDIR to a large volume when the root filesystem is small; image
# builds write several gigabytes there.
MODEL_ROOT="${MODEL_ROOT:-/data/models}"
SERVICE="${SERVICE:-}"
PORT="${PORT:-}"

container_name() { echo "spacewalk-${SERVICE}"; }
image_name() { echo "localhost/spacewalk-${SERVICE}:latest"; }

wait_health() {
  local url="$1" timeout_s="${2:-300}" deadline=$((SECONDS + timeout_s))
  until curl -fsS --max-time 5 "$url" >/dev/null 2>&1; do
    if [ "$SECONDS" -ge "$deadline" ]; then
      echo "health check failed after ${timeout_s}s: $url" >&2
      podman logs --tail 50 "$(container_name)" >&2 || true
      return 1
    fi
    sleep 5
  done
  echo "healthy: $url"
}

remove_container() {
  podman rm -f "$(container_name)" >/dev/null 2>&1 || true
}

# Verify $MODEL_ROOT/<weights_subdir> against the HF API LFS sha256s.
# $1 = HF repo id, $2 = weights subdir under MODEL_ROOT, rest: --include globs.
# Runs inside a python container (same pattern as fetch-weights.sh).
verify_weights() {
  local repo="$1" subdir="$2"; shift 2
  podman run --rm \
    -v "${MODEL_ROOT}/${subdir}:/weights" \
    -v "$(pwd)/../verify.py:/verify.py:ro" \
    docker.io/library/python:3.12-slim-bookworm \
    python /verify.py "$repo" /weights "$@"
}
