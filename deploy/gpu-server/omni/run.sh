#!/usr/bin/env bash
# MiniCPM-o 4.5 Q4_K_M duplex on RTX 3090 (GPU 2), port 8034.
# /models is read-only. The shared media tree $HOME/spacewalk/media is
# mounted at /media - the same path the Spacewalk server mounts, so
# perception local_media_dir == remote_media_dir == /media and
# omni_init's model_dir/output_dir resolve to genuinely shared files.
# No fixed /out: omni_init takes output_dir from the client.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=omni; PORT=8034; GPU=2
MEDIA_DIR="${MEDIA_DIR:-$HOME/spacewalk/media}"
podman build -t "$(image_name)" -f Containerfile .
mkdir -p "$MEDIA_DIR"
remove_container
podman run -d --restart=no --name "$(container_name)" \
  --device "nvidia.com/gpu=${GPU}" --shm-size=2g \
  -p "127.0.0.1:${PORT}:${PORT}" \
  -v "${MODEL_ROOT}/minicpm-o:/models:ro" \
  -v "$MEDIA_DIR:/media" \
  "$(image_name)"
