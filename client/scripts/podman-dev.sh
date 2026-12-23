#!/usr/bin/env bash
# Run a command inside the pinned Nix container with this repo mounted.
# Usage: scripts/podman-dev.sh [command...]   (defaults to `just check`)
set -euo pipefail

cd "$(dirname "$0")/.."
IMAGE="localhost/freefall-nix-dev:2026-12-21"
if ! podman image exists "$IMAGE"; then
    podman build -f Containerfile.nix -t "$IMAGE" .
fi
podman volume create freefall-nix-store >/dev/null 2>&1 || true
# TTY flag only when stdin is a terminal (podman warns otherwise).
TTY=""
[ -t 0 ] && TTY="-it"
# Intel iGPU render node (never the NVIDIA renderD129, in use by the
# model server): lets headless Sway use gles2 so niri can nest (winit).
DEVICE_ARGS=()
[ -e /dev/dri/renderD128 ] && DEVICE_ARGS=(--device /dev/dri/renderD128)
podman run --rm $TTY --network host "${DEVICE_ARGS[@]}" \
    --mount "type=bind,source=$PWD,target=/workspace" \
    --mount "type=volume,source=freefall-nix-store,target=/nix/store" \
    -w /workspace \
    "$IMAGE" \
    nix --experimental-features 'nix-command flakes' develop --no-write-lock-file \
        --option sandbox false --option build-users-group '' -c "${@:-just check}"
