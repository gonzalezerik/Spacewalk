#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source_dir="${FREEFALL_SOURCE:-$PWD/client}"
image=localhost/spacewalk-worker-dev:2026-12-21
podman --storage-opt overlay.ignore_chown_errors=true build -t "$image" -f Containerfile.worker .
podman run --rm --network host \
  -v "$source_dir:/freefall:ro" \
  -v spacewalk-worker-nix:/nix \
  -v spacewalk-worker-target:/fixture \
  -v spacewalk-worker-cargo:/root/.cargo \
  -e CARGO_TARGET_DIR=/fixture -e CARGO_BUILD_JOBS=2 \
  "$image" nix --experimental-features 'nix-command flakes' develop /freefall \
  --no-write-lock-file --option sandbox false --option build-users-group '' \
  -c bash -c 'cargo build --locked --bin freefall-rtc && cargo test --locked --bin freefall-rtc session_created_sent_with_the_sctp_handshake_reaches_the_command_channel -- --nocapture'
