# beehive

Bee Swarm Simulator macroing in containers: one worker per Roblox account,
one control plane over all of them.

```
                    you ──https/VPN──▶ ┌──────────────── control ────────────────┐
                                       │ dashboard · login · API · noVNC client  │  :8080 (loopback)
                                       └────────────┬────────────────────────────┘
                                   network "hive"   │ bearer token, internal only
                       ┌────────────────────────────┼────────────────────────────┐
                       ▼                            ▼                            ▼
             ┌─────── worker alpha ───────┐   worker beta …                worker …
             │ agent (supervisor + API)   │
             │  ├ display  Xvfb (run) or sway+wayvnc (setup)
             │  ├ Roblox   Cordial (Android client, native)
             │  └ macro    Fuzzy Macro + beehive patches
             │ /data volume: sign-in, Roblox build, macro settings
             └──────────── network "egress" ──▶ Roblox
```

* **Client: [Cordial](https://github.com/luohoa97/cordial)** (GPL-3.0) runs
  Roblox's official Android build natively on Linux. It is the only Linux
  client built for headless launches (`--profile X --play --place-id N`), one
  data root per instance and several accounts. Installed from Cordial's GitHub
  release `.deb`, pinned by SHA-256 and checked against Cordial's keyless
  Sigstore signature during the build (the apt repository lags releases, and
  new Roblox builds need new Cordials: Roblox 2.748 needs 0.34.2).
  `just cordial-bump <version> <sha256>` moves to a newer one.
* **Macro: [Fuzzy Macro](https://github.com/Fuzzy-Team/Fuzzy-Macro)**
  (BSD-3), pinned to a commit, plus the patches in `patches/fuzzy/`. They're
  ours and only add what this setup needs:
  1. a Linux/X11 backend (Xlib windows, XTEST input, client control through the agent);
  2. a NumPy port of Fuzzy's closed-source image matcher (it only ships macOS/Windows binaries);
  3. RapidOCR on ONNX Runtime instead of easyocr+torch (hundreds of MB smaller);
  4. a headless web UI, a token-protected control API, and no self-updates.
* **Agent** (`worker/agent`): starts and restarts everything, reads game
  events from Cordial's runtime control socket, reports CPU/RAM per process
  from cgroups and `/proc`, relays VNC, and proxies Fuzzy's UI.
* **Control plane** (`control/`): the dashboard. Fleet view with live
  thumbnails, macro start/pause/stop, client restarts and joins, live screen
  (noVNC), Fuzzy's own settings UI embedded per worker, logs, events, and a
  guided setup.
  * One poller asks the workers for status, only while a browser is
    watching, and pushes snapshots to every open tab over Server-Sent Events.
    It polls again right after a command, so buttons feel instant.
  * The UI is Preact + htm: components and hooks in one ~13 KB vendored ES
    module, no bundler, no build step, CSP-safe.
* **Shared code** (`common/beehive_common`): the HTTP/WebSocket relay and
  secret loading, used by both Python services. Each hop strips cookies,
  tokens and Origin before passing a request on.

## Quick start

Needs Docker with Buildx and [`just`](https://github.com/casey/just).

```bash
cp .env.example .env
just build          # cordial -> worker, and control
just secrets        # agent token + admin password (argon2id hash)
just up             # http://127.0.0.1:8080
```

Then, once per account, in the dashboard: **Open → Setup**:

1. **Enter setup mode.** The worker swaps its cheap X display for a small
   Wayland desktop, because Cordial's sign-in needs a web view and X11 has
   none.
2. **Download Roblox.** Screen tab (it's interactive in setup mode). Press
   the big **Roblox** button in Cordial: with no build yet it opens "Set up
   Roblox" → **Download Roblox**. Cordial never updates Roblox in the
   background inside a container (it can't ask NetworkManager whether the
   connection is metered), so later updates are ☰ → Preferences → Roblox.
3. **Sign in.** Press **Roblox** again, sign in to the account this worker
   plays inside the game, then close it.
4. **Switch to run mode.** Roblox starts fullscreen and joins Bee Swarm
   Simulator; set fields and patterns in the **Macro** tab and press
   **Start**.

### More accounts

Copy the `alpha` block in `compose.yaml` (and its volume) to `beta`, add
`beta=http://beta:7000` to `BEEHIVE_WORKERS` in `.env`, and `just up`.

## Images

Separate Dockerfiles, one bake file:

| File | Image | What's in it |
|---|---|---|
| `docker/Dockerfile.cordial` | `beehive/cordial` | Debian trixie + Python 3.12, Cordial, Mesa (lavapipe), Xvfb, x11vnc, sway, wayvnc |
| `docker/Dockerfile.fuzzy` | `beehive/worker` | `FROM cordial` + patched Fuzzy, its venv, the agent |
| `docker/Dockerfile.control` | `beehive/control` | aiohttp + argon2 app, static UI, noVNC |

`docker buildx bake worker` builds `cordial` first: in `docker-bake.hcl` the
worker's `FROM cordial` is the cordial target (`contexts = { cordial =
"target:cordial" }`). Builds pin base images by digest, Fuzzy and noVNC by
commit, and Cordial by version, SHA-256 and Sigstore signature.

## Lean by default

* 30 fps cap (`CORDIAL_FRAME_RATE_LIMIT`), no audio device, keep-alive
  throttling off so an "unfocused" game doesn't slow down.
* FastFlags from Roblox's public allowlist only (anything else is ignored by
  the engine): quality level 1, no MSAA, lowest textures, no grass
  (`worker/config/cordial/flags.lean.json`). `BEEHIVE_GRAPHICS=aggressive`
  also pauses lighting voxels; check detection before using it.
* VNC only runs while someone is watching (stops 60 s after the last viewer).
* Thumbnails only refresh while the dashboard tab is visible.
* **Use a GPU.** Software rendering (lavapipe) can't keep Roblox playable at
  1080p even with 8 cores. Copy `examples/compose.override.nvidia.yaml` (or
  `.dri.yaml` for Intel/AMD) to `compose.override.yaml` and set `RENDER_GID`.
  The worker then runs sway on the GPU's render node with a rootful Xwayland
  inside it as the game's X display; capture, input, VNC and screenshots are
  unchanged.

The resolution defaults to 1920×1080 because much of Fuzzy's on-screen
geometry assumes it. Smaller is cheaper, but some detections may stop working.

## Security

* **One open port**, the control plane, bound to `127.0.0.1`. Put a TLS
  reverse proxy or VPN in front to reach it remotely, and set
  `BEEHIVE_COOKIE_SECURE=1`.
* **Login:** one admin password stored as an argon2id hash; server-side
  sessions in an `HttpOnly; SameSite=Strict` cookie; 8 failures per 10 minutes
  per address locks login.
* **CSRF:** state changes need a same-origin `Origin` and an `X-Beehive`
  header that only the app's own script sends. WebSockets must be same-origin.
* **CSP:** `default-src 'self'` with no inline script for the app. Fuzzy's UI
  is the exception: it needs inline script and is only served framed under
  `/w/<worker>/fuzzy/`. It runs same-origin as the dashboard, so its code is
  trusted. It's a pinned commit you can read, plus our patches.
* **Workers** sit on an `internal` network with no published ports. The
  control plane reaches them with a bearer token (a Docker secret) that the
  browser never sees. Fuzzy's UI and API listen on the worker's loopback only,
  behind the agent. The macro reaches the agent over a `0600` Unix socket with
  its own per-start token.
* **Containers:** non-root, read-only root filesystem, `cap_drop: ALL`,
  `no-new-privileges`, and pid/memory/CPU limits.
* **Join links** from the macro or API are checked against a strict allowlist
  and rewritten to the one form the engine accepts.
* **What's sensitive:** each worker's `/data` volume holds that account's
  Roblox session in a `0600` file (`CORDIAL_SECRET_STORE=file`), because
  there's no desktop keyring in a container. Treat the volume like a password.
  Setup mode turns off WebKit's internal sandbox for the sign-in page; the
  container is still the boundary.

## Working on the Fuzzy patches

```bash
just patch-setup fuzzy            # .work/fuzzy = upstream@pinned + patches as commits
# edit, commit in .work/fuzzy
just patch-refresh fuzzy          # back to patches/fuzzy/*.patch
just patch-check fuzzy            # do they apply to the pinned commit?
just patch-bump fuzzy <sha>       # move to a newer upstream and rebase
```

## Tests

`just test` compiles everything and runs the unit tests: join-link
validation, FastFlag merging, and control-plane auth, CSRF and headers
against a fake worker.

## Status

Built and run here, end to end through the control plane:
* all three images build; 14 unit tests pass;
* login, the SSE fleet stream, and container/process CPU and RAM (cgroup v1
  and v2);
* Fuzzy's full UI and its websocket through both proxies; macro start/stop
  on Linux (spawn start method, RapidOCR, NumPy matcher);
* run-mode screenshots, VNC through both proxies;
* setup mode: sway headless + wayvnc + Cordial 0.34.1's launcher, shown in
  the Screen tab and ready for Download Roblox / sign-in;
* Cordial reports "no Roblox build" and the worker stops retrying and asks
  for setup.

**Not yet tested against a live Roblox session.** That needs an account and is
best done on your machine:

* Cordial under Xvfb with lavapipe: FPS and CPU at 1080p, and whether
  `CORDIAL_X11=1` input reaches the game from XTEST.
* Fuzzy's Windows-tuned detections on the Android client's UI.
* Camera turns through relative XTEST motion.
* Whether Fuzzy's `roblox://placeID=…` rejoin links, rewritten to
  `roblox://experiences/start?placeId=…`, land on the right server.
* Roblox build updates: Cordial sees no network manager in a container and
  treats the connection as metered, so update the build from setup mode.

Use an account you can afford to lose. Bee Swarm Simulator's developer has
tolerated input-only macros, but Roblox's terms still apply. Cordial's
authors also decline to support several clients per machine; beehive runs one
client per container.
