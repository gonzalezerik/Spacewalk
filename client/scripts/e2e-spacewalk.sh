#!/usr/bin/env bash
# End-to-end check against the Spacewalk ScriptedBrain (text1 ink + move + click
# at 64,64). Run inside the freefall headless Nix shell with --network
# host, server already listening on 127.0.0.1:18080.
set -u
export HOME=/tmp/e2e-home XDG_RUNTIME_DIR=/tmp/e2e-home
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_BACKEND=dummy
export PATH=/workspace/target/release:$PATH
mkdir -p "$HOME"
printf 'xwayland disable\noutput * mode 1280x720\nseat seat0 fallback true\n' > "$HOME/sway.conf"
sway -c "$HOME/sway.conf" > "$HOME/sway.log" 2>&1 &
SWAY_PID=$!
for i in $(seq 1 40); do ls "$HOME"/wayland-* >/dev/null 2>&1 && break; sleep 0.25; done
export WAYLAND_DISPLAY=$(ls "$HOME"/wayland-* | head -1 | xargs -n1 basename)
export SWAYSOCK=$(ls "$HOME"/sway-ipc.*.sock | head -1)
echo "wayland=$WAYLAND_DISPLAY sway=$SWAY_PID"
mousepad /tmp/e2e.txt > "$HOME/mousepad.log" 2>&1 &
sleep 2
timeout 25 freefall --mode linux --no-mic --fps 5 --timeout 12 \
  --service-url http://127.0.0.1:18080/realtime/sd --service-auth none \
  --prompt "hello-e2e" --trace /tmp/e2e-trace.jsonl > "$HOME/freefall.log" 2>&1 &
FF_PID=$!
sleep 4
grim /tmp/e2e-shot.png 2>"$HOME/grim.log" || true
wait $FF_PID
echo "freefall exit=$?"
kill $SWAY_PID 2>/dev/null
echo "--- trace events ---"
grep -o '"type":"[^"]*"' /tmp/e2e-trace.jsonl 2>/dev/null | sort | uniq -c
grep -o '"tool":"text1"[^}]*' /tmp/e2e-trace.jsonl 2>/dev/null | head -3
grep -c 'computer.move' /tmp/e2e-trace.jsonl 2>/dev/null
grep -o '"type":"computer.click"[^}]*' /tmp/e2e-trace.jsonl 2>/dev/null | head -3
grep -o '"results":\[[^]]*\]' /tmp/e2e-trace.jsonl 2>/dev/null | head -2
# Assert: ink, move and click all present, all three results succeeded.
set -e
grep -q '"type":"computer.ink"' /tmp/e2e-trace.jsonl
grep -q '"type":"computer.move"' /tmp/e2e-trace.jsonl
grep -q '"type":"computer.click"' /tmp/e2e-trace.jsonl
RESULTS=$(grep -o '"results":\[[^]]*\]' /tmp/e2e-trace.jsonl | head -1)
[ "$(grep -o '"status":"succeeded"' <<<"$RESULTS" | wc -l)" -eq 3 ]
echo "E2E ASSERT OK: ink+move+click all succeeded"
echo "--- freefall log tail ---"
tail -15 "$HOME/freefall.log"
echo "--- shot ---"; ls -la /tmp/e2e-shot.png 2>/dev/null
