#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
image=localhost/spacewalk-dev:1.94.0
podman --storage-opt overlay.ignore_chown_errors=true build -t "$image" -f Containerfile .
case "${1:-test}" in
  test) shift || true; scripts/build-worker.sh; args=(cargo test --workspace "$@");;
  *) args=("$@");;
esac
podman run --rm --network host -v "$PWD:/work:Z" -v spacewalk-registry:/usr/local/cargo/registry -v spacewalk-target:/work/target -v spacewalk-worker-target:/fixture:ro -v spacewalk-worker-nix:/nix:ro -e CARGO_BUILD_JOBS=2 -e RUST_TEST_THREADS=1 -e FREEFALL_RTC=/fixture/debug/freefall-rtc "$image" "${args[@]}"
