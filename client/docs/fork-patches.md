# Changes to Freefall for Spacewalk

Based on Freefall 0.14.0. With the default settings, Freefall still behaves as
it does upstream unless noted.

## 1. Configurable signaling endpoint + no-login auth

- **What:** `--service-url` / `service_url` config key (default
  `https://chatgpt.com/realtime/sd`) and `--service-auth` / `service_auth`
  config key with modes `codex` (default, upstream behaviour), `none`
  (no Authorization header and no account-id header; Spacewalk's
  `none` mode accepts headerless requests), and `token:<value>` (static bearer token,
  no `chatgpt-account-id` header). Non-Codex modes skip ChatGPT account
  lookup in `signal_with_planner` and in the `ensure_cli_auth` call sites;
  `--probe` reports the configured endpoint/auth instead of account usage.
  Non-Codex signaling clients allow plain `http` (loopback/LAN servers);
  the Codex client keeps its HTTPS-only, bearer + account-id behaviour.
- **Why:** Spacewalk runs its own signaling service on the LAN; the
  client must be able to point at it without a ChatGPT login.
- **Upstream status:** not submitted.
- **Drop when:** upstream gains a configurable service endpoint / auth
  mode, or Spacewalk is retired.

## 2. Other changes

- With any sign-in mode other than `codex`, the control bar skips the ChatGPT
  sign-in.
- On niri, shortcuts run through its control socket, and the shortcuts and the
  list of open windows are reported to self-hosted services.
- Portrait displays use the full 720p pixel budget.
- Self-hosted services can draw one held stroke through many points, and
  straight strokes move in longer steps.
- Keys are never sent to Freefall's own control bar.
- Added a Podman development environment and end-to-end checks that run in a
  private, hidden Wayland desktop.
