#!/usr/bin/env python3
"""Thin WebSocket wrapper around Qwen3-ASR 1.7B.

Wire protocol :

  Client -> server (JSON, first message):
      {"type": "start", "sample_rate": 16000, "channels": 1,
       "encoding": "pcm_s16le"}
  Client -> server (binary): little-endian mono PCM16 chunks.
  Client -> server (JSON): {"type": "flush"}  (finalize current utterance,
                          keep the stream open) / {"type": "stop"}
                          (flush, then close)
  Server -> client (JSON):
      {"type": "ready"}
      {"type": "transcript", "text": "...", "final": false|true,
       "utterance_id": "u1"}
      {"type": "error", "message": "..."}

Partial (final=false) transcripts signal barge-in; only final transcripts
become planner inputs.

A client may send {"type": "names", "names": ["Krita", ...]} at any time: names
likely to be spoken, such as open programs. They steer the spelling.

Partials are re-decoded from the accumulated utterance at 320 ms boundaries;
flush/stop decode all of it as the final transcript.
"""
import argparse, asyncio, json, logging, re, threading
import numpy as np
from fastapi import FastAPI, WebSocket, WebSocketDisconnect

logging.basicConfig(level=logging.INFO)
log = logging.getLogger("asr")
LOCK = threading.Lock()


def load_model(path: str):
    import torch
    from transformers import AutoModelForMultimodalLM, AutoProcessor
    processor = AutoProcessor.from_pretrained(path)
    model = AutoModelForMultimodalLM.from_pretrained(path, device_map="cuda", dtype=torch.bfloat16)
    return processor, model.eval()


def words(text: str) -> list[str]:
    return re.sub(r"[^\w ]", " ", text.lower()).split()


def transcribe(processor, model, pcm16: bytes, sample_rate: int, names: list[str]) -> str:
    import torch
    audio = np.frombuffer(pcm16, dtype=np.int16).astype(np.float32) / 32768.0
    audio = audio[-30 * sample_rate:]
    audio = audio - audio.mean()  # Some microphones have a constant offset.
    hint = "Voice commands to a computer."
    if names:
        hint += " Programs: " + ", ".join(names) + "."
    with LOCK, torch.inference_mode():
        inputs = processor.apply_transcription_request(
            audio=audio, language="English", prompt=hint).to(model.device, model.dtype)
        output = model.generate(**inputs, max_new_tokens=200)
    text = processor.decode(output[:, inputs["input_ids"].shape[1]:],
                            return_format="transcription_only")
    text = text[0] if isinstance(text, list) else text
    # Without speech the model repeats the hint.
    return "" if words(text)[:4] == words(hint)[:4] else text


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--port", type=int, default=8035)
    args = ap.parse_args()
    processor, model = load_model(args.model)
    transcribe(processor, model, bytes(32000), 16000, [])
    log.info("Qwen3-ASR loaded from %s", args.model)

    app = FastAPI(title="spacewalk-asr")

    @app.get("/health")
    def health():
        return {"status": "ok"}

    @app.websocket("/ws")
    async def stream(ws: WebSocket):
        await ws.accept()
        utterance_id = 0
        try:
            first = await ws.receive_json()
            if first.get("type") != "start":
                await ws.send_json({"type": "error", "message": "first message must be start"})
                await ws.close(code=1008)
                return
            if first.get("encoding", "pcm_s16le") != "pcm_s16le" or int(first.get("channels", 1)) != 1:
                await ws.send_json({"type": "error", "message": "only pcm_s16le mono is supported"})
                await ws.close(code=1008)
                return
            sample_rate = int(first.get("sample_rate", 16000))
            chunk_bytes = max(320, sample_rate * 2 * 320 // 1000)  # 320 ms
            buffer = bytearray()
            last_partial = ""
            names: list[str] = []
            await ws.send_json({"type": "ready"})
            while True:
                msg = await ws.receive()
                if "bytes" in msg and msg["bytes"]:
                    buffer += msg["bytes"]
                    if len(buffer) >= chunk_bytes and len(buffer) != chunk_bytes:
                        text = await asyncio.to_thread(transcribe, processor, model, bytes(buffer), sample_rate, names)
                        if text.strip() and text != last_partial:
                            last_partial = text
                            await ws.send_json({"type": "transcript", "text": text,
                                                "final": False, "utterance_id": f"u{utterance_id}"})
                elif "text" in msg:
                    try:
                        ctrl = json.loads(msg["text"])
                    except json.JSONDecodeError:
                        continue
                    if ctrl.get("type") == "names":
                        names = [str(n)[:40] for n in ctrl.get("names", [])][:40]
                    if ctrl.get("type") in ("flush", "stop"):
                        if buffer:
                            text = await asyncio.to_thread(transcribe, processor, model, bytes(buffer), sample_rate, names)
                            # Always emit the final (possibly empty) so flush/stop
                            # callers can rely on a terminating transcript.
                            await ws.send_json({"type": "transcript", "text": text,
                                                "final": True, "utterance_id": f"u{utterance_id}"})
                        buffer.clear()
                        last_partial = ""
                        utterance_id += 1
                        if ctrl["type"] == "stop":
                            await ws.close()
                            return
                elif msg.get("type") == "websocket.disconnect":
                    return
        except WebSocketDisconnect:
            return
        except Exception as exc:
            log.exception("stream failed")
            try:
                await ws.send_json({"type": "error", "message": str(exc)})
            except Exception:
                pass

    import uvicorn
    uvicorn.run(app, host="0.0.0.0", port=args.port, log_level="info")


if __name__ == "__main__":
    main()
