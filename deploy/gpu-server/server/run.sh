#!/usr/bin/env bash
# Spacewalk server (host network, alongside the models).
# Started separately, after the model services (not part of up.sh).
# Listens on 127.0.0.1:18080 (LISTEN override). The live model on 8036
# watches, plans, and aims; decision, tts, and asr are on 8031, 8033, 8035.
set -euo pipefail
cd "$(dirname "$0")"
source ../common.sh; SERVICE=server; PORT=18080
REPO_ROOT="$(cd ../../.. && pwd)"
LISTEN="${LISTEN:-127.0.0.1:18080}"

# Build from a staging copy of the repo root (avoids target/ in context).
stage="$(mktemp -d)"
cp "$REPO_ROOT/Cargo.toml" "$REPO_ROOT/Cargo.lock" "$stage/"
cp -r "$REPO_ROOT/crates" "$stage/"
mkdir -p "$stage/eval"
cp -r "$REPO_ROOT/eval/gate" "$stage/eval/"
podman build -t "$(image_name)" -f Containerfile "$stage"
rm -rf "$stage"

# Config: models.example.toml shape, adapted (host network, so the
# model ports are direct, not tunnels). Decision model "/models" is the mounted-model
# alias per README.
config="$(mktemp)"
cat > "$config" <<TOML
listen = "${LISTEN}"
auth = "none"
brain = "model"
max_steps = 12
gate = true

[models]
decision_model = "/models"

[models.decision]
enabled = true
endpoint = "http://127.0.0.1:8031"
timeout_ms = 10000

[models.stt]
enabled = true
endpoint = "ws://127.0.0.1:8035/ws"
timeout_ms = 10000

[models.tts]
enabled = true
endpoint = "http://127.0.0.1:8033"
timeout_ms = 30000

[models.live]
enabled = true
endpoint = "http://127.0.0.1:8036"
timeout_ms = 30000

[models.drawing]
enabled = true
endpoint = "${DRAWING:-http://127.0.0.1:18092}"
timeout_ms = 30000
TOML
echo "server config: $config (left in place for inspection)"
remove_container
podman run -d --restart=no --network host --name "$(container_name)" \
  -v "$config:/config/spacewalk.toml:ro" \
  "$(image_name)"
