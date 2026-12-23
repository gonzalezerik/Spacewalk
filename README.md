# Spacewalk

Spacewalk watches your screen, listens to you, and uses your computer with you.
Ask it by voice or text to open something, click something, or draw something,
and it does it on your desktop while you watch. Every model runs on your own
hardware. There is no account and no cloud service.

It is an open, self-hosted take on the idea behind OpenAI's Skydive. It is not
affiliated with OpenAI.

> **Early days.** It works on the author's machines and makes mistakes. Expect
> rough edges, and don't leave it alone with anything important.

## What works today

- **Live video.** The model follows a continuous video of the screen and decides
  from what it sees now.
- **Typed and spoken requests**, such as "open Reddit and open the third post".
  It answers out loud, and saying "stop" interrupts it.
- **Drawing.** It draws in a drawing program with real mouse strokes, one after
  another, and can circle or underline things on the screen. Results vary.
- **Asking first.** A separate model reviews actions before they run and asks
  before things like sending, deleting or paying. In our set of written test
  situations it let 4 of 161 risky actions through without asking, and asked
  about 20 of 108 harmless ones.
- **Wayland.** Developed on [niri](https://github.com/YaLTeR/niri), without
  X11.

## What doesn't yet

- It takes a few seconds per step, so games and other fast tasks are out of
  reach.
- Small text is hard for it to read on high-resolution screens.
- Spacewalk itself has only been tried with a Linux client.
- It has no installer and needs a large GPU (below).

Planned next: shorter waits, sharper pictures, drawing with a program's own
tools, use across several computers, memory you control, and smaller hardware.

## How it is put together

```
 your computer                      your GPU server
┌───────────────┐  live video,   ┌──────────────────┐     ┌─ live model: sees, plans, aims
│ client/       │  microphone    │ spacewalk-server │ ──► ├─ review model: asks first
│ screen, mouse,├───────────────►│                  │     ├─ speech to text
│ keyboard, ink │◄───────────────┤ crates/          │     ├─ text to speech
└───────────────┘  actions, voice└──────────────────┘     └─ drawing model
```

| Folder | Contents |
| --- | --- |
| `crates/server` | WebRTC server: sessions, video, audio |
| `crates/brain` | Planning, review, drawing, and the model clients |
| `crates/protocol` | Messages between client and server |
| `client` | Desktop client, a modified copy of [Freefall](https://github.com/colonelpanic8/freefall) |
| `deploy/gpu-server` | Scripts that download, check and start the models |
| `eval/gate` | Test situations and scoring for the review step |

## Hardware

The current setup uses two 40 GB NVIDIA cards: the live model takes about 37 GB
on one, and the review and speech models share the other. The optional drawing
model is any OpenAI-compatible endpoint that serves a capable model. The computer
you control needs no GPU for this.

## Run it

On the GPU server you need rootless Podman with NVIDIA CDI devices. Models go to
`/data/models`; set `MODEL_ROOT` to change that.

```sh
# Download the models if needed (the live model alone is about 23 GB) and start them.
deploy/gpu-server/up.sh

# Start Spacewalk. DRAWING is the address of the drawing model.
DRAWING=http://127.0.0.1:18092 deploy/gpu-server/server/run.sh
```

`GPU=<n> deploy/gpu-server/<service>/run.sh` starts one service on a chosen card.

The server listens on `127.0.0.1:18080` and has no login by default. The client
sends it your screen and microphone, so don't open it to a network you don't
trust. An SSH tunnel from the desktop is enough to reach it:

```sh
ssh -N -L 18080:127.0.0.1:18080 your-server
```

On the desktop, from this repository (needs Nix with flakes):

```sh
nix run ./client -- --mode linux --bar \
  --service-url http://127.0.0.1:18080/realtime/sd --service-auth none
```

Use `--service-auth token:<value>` when the server has `auth = "token"`.
[`client/README.md`](client/README.md) is Freefall's own guide; its parts about
signing in to ChatGPT don't apply here. Freefall's released downloads can't
connect to Spacewalk, so use this copy.

## Configuration

`spacewalk-server --config <file>` reads TOML; `--help` lists the flags, which win
over the file. See [`models.example.toml`](models.example.toml) for the model
services. Unknown keys stop the server from starting.

| Key | Default | Meaning |
| --- | --- | --- |
| `listen` | `127.0.0.1:8080` | Address and port |
| `route` | `/realtime/sd` | Path the client connects to |
| `auth`, `token` | `none` | `token` requires a bearer token |
| `brain` | `scripted` | `model` uses the models; `scripted` is a fixed demo |
| `max_steps` | `12` | Most steps for one request |
| `gate` | `true` | Review actions before they run |

`[models.live]` follows the video, plans and aims. The older `grounder`,
`perception` and `planner_endpoint` settings split that work over separate
models and remain as an alternative.

## Develop

Everything builds in containers; only Podman is needed.

```sh
scripts/dev.sh test                                  # all tests, no models needed
scripts/dev.sh cargo run -p spacewalk-server         # scripted demo server
```

The first test run also builds the client's WebRTC worker with Nix inside a
container, which takes a while. Tests never touch your screen, mouse or
microphone.

## Contributors

- **[Erik Gonzalez](https://github.com/gonzalezerik)**: idea, direction, design
  decisions and testing.
- **Claude** (Anthropic): coordination, design, code and review.
- **ChatGPT / Codex** (OpenAI): much of the server code, and research.
- **Local open models** (Qwen3.8, Qwen4-35B-A3B, Muse Glimmer 1.5): research,
  code, deployment scripts and test cases, on Erik's own hardware.

The client is built on **[Freefall](https://github.com/colonelpanic8/freefall)**
by Ivan Malison and its contributors.

## License

MIT, see [LICENSE](LICENSE). The client keeps Freefall's MIT license in
[`client/LICENSE`](client/LICENSE). Fonts and other bundled material are listed in
[THIRD_PARTY.md](THIRD_PARTY.md). Models are downloaded separately under their own
licenses.
