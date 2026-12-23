#!/usr/bin/env python3
"""Thin HTTP wrapper around Qwen3-TTS-12Hz-0.6B-CustomVoice, sped up by
faster-qwen3-tts (MIT): about 0.15 s to the first sound.

  POST /stream      {"text": "...", "language": "English" (opt),
                     "speaker": "Vivian" (opt), "instruct": "..." (opt)}
    -> 200 raw 16-bit mono PCM as it is made; X-Sample-Rate holds the rate
  POST /synthesize  same request -> 200 audio/wav, complete
  GET /health       -> {"status": "ok"}

Clients only speak with the built-in timbres; there is no voice cloning.
"""
import argparse, io, logging, queue, threading, time
import numpy as np
import soundfile as sf
import torch
from fastapi import FastAPI, HTTPException
from fastapi.responses import Response, StreamingResponse
from pydantic import BaseModel

logging.basicConfig(level=logging.INFO)
log = logging.getLogger("tts")


class SynthesizeRequest(BaseModel):
    text: str
    language: str = "English"
    speaker: str = "Vivian"
    instruct: str | None = None


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", required=True)
    ap.add_argument("--port", type=int, default=8033)
    args = ap.parse_args()

    from faster_qwen3_tts import FasterQwen3TTS
    tts = FasterQwen3TTS.from_pretrained(
        args.model, device="cuda:0", dtype=torch.bfloat16, attn_implementation="sdpa")
    # The captured graphs share one set of buffers: one utterance at a time. A
    # thread of its own makes them, so a listener who leaves can never block it.
    jobs: queue.Queue = queue.Queue()
    busy_since = [None]

    def work():
        while True:
            req, out, gone = jobs.get()
            if gone.is_set():
                continue
            busy_since[0] = time.monotonic()
            try:
                for audio, rate, _ in tts.generate_custom_voice_streaming(
                        text=req.text, speaker=req.speaker, language=req.language,
                        instruct=req.instruct or None, chunk_size=4):
                    if gone.is_set():
                        break
                    out.put((np.asarray(audio, dtype=np.float32), int(rate)))
                out.put(None)
            except Exception as exc:
                log.exception("synthesis failed")
                out.put(exc)
            finally:
                busy_since[0] = None

    threading.Thread(target=work, daemon=True).start()

    def pieces(req: SynthesizeRequest):
        out, gone = queue.Queue(), threading.Event()
        jobs.put((req, out, gone))
        try:
            while (piece := out.get(timeout=60)) is not None:
                if isinstance(piece, Exception):
                    raise piece
                yield piece
        finally:
            gone.set()

    for _ in pieces(SynthesizeRequest(text="Warming up the voice.")):
        pass
    log.info("Qwen3-TTS ready from %s", args.model)

    app = FastAPI(title="spacewalk-tts")

    @app.get("/health")
    def health():
        since = busy_since[0]
        if since is not None and time.monotonic() - since > 60:
            raise HTTPException(503, "synthesis is stuck")
        return {"status": "ok"}

    def started(req: SynthesizeRequest):
        """The generator past its first piece, so failures are still a 502."""
        if not req.text.strip():
            raise HTTPException(400, "text is required")
        made = pieces(req)
        try:
            return *next(made), made
        except Exception as exc:
            log.exception("synthesis failed")
            raise HTTPException(502, f"synthesis failed: {exc}") from exc

    @app.post("/stream")
    def stream(req: SynthesizeRequest):
        first, rate, rest = started(req)

        def body():
            try:
                yield pcm16(first)
                for audio, _ in rest:
                    yield pcm16(audio)
            finally:
                rest.close()
        return StreamingResponse(
            body(), media_type="application/octet-stream", headers={"X-Sample-Rate": str(rate)})

    @app.post("/synthesize")
    def synthesize(req: SynthesizeRequest):
        first, rate, rest = started(req)
        audio = np.concatenate([first, *(a for a, _ in rest)])
        buf = io.BytesIO()
        sf.write(buf, audio, rate, format="WAV")
        return Response(buf.getvalue(), media_type="audio/wav")

    import uvicorn
    uvicorn.run(app, host="0.0.0.0", port=args.port, log_level="info")


def pcm16(audio: np.ndarray) -> bytes:
    return (np.clip(audio, -1, 1) * 32767).astype("<i2").tobytes()


if __name__ == "__main__":
    main()
