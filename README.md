<p align="center">
  <img src="hub/web/static/icon.svg" alt="BeeHive" width="96">
</p>

<h1 align="center">BeeHive</h1>

<p align="center">
  <a href="https://github.com/MathiasDevelopes/BeeHive/actions/workflows/image.yml"><img src="https://github.com/MathiasDevelopes/BeeHive/actions/workflows/image.yml/badge.svg" alt="image build"></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20Docker%20Desktop-informational" alt="platform">
  <img src="https://img.shields.io/badge/hub-Rust-orange" alt="Rust">
</p>

<p align="center"><em>Bee Swarm Simulator macros for several Roblox accounts, in one Docker container, behind one dashboard.</em></p>

---

BeeHive downloads Roblox for you, keeps it updated, and gives every account its own headless screen, game and macro. You add accounts, sign in, pick a macro and press **Start** in the browser; no Windows and no display needed.

* **Roblox** runs through [Cordial](https://github.com/luohoa97/cordial), which runs Roblox's official Android client natively on Linux.
* **Macros**, one per account, your choice:
  * [Fuzzy Macro](https://github.com/Fuzzy-Team/Fuzzy-Macro), patched to run on Linux.
  * [Natro Macro](https://github.com/NatroTeam/NatroMacro), the Windows macro, in a small Wine of our own that shows it the game and passes its input on.

## Features

- **One container, many accounts:** each account gets its own desktop, game and macro, started and restarted for you.
- **One dashboard:** accounts, a live screen to sign in or watch, and every macro setting in the macro's own grouping.
- **Roblox kept current:** a new build is fetched every 6 hours and checked against Roblox's signature; if it doesn't start, the account rolls back.
- **GPU or CPU:** Intel, AMD and NVIDIA on Linux, any card on Windows through DirectX, and a CPU fallback.
- **Private servers:** paste a server or share link and a running game moves there.
- **Locked down:** one loopback port, non-root, read-only, no capabilities, and every download pinned and verified at build time.

## How it works

![From container to honey: the image, the hub, each account's desktop, Roblox through Cordial, the macro's screen and input, and the gather and convert loop in game](docs/architecture.svg)

One Rust process, the hub, owns the dashboard, the accounts and the Roblox builds. Each account is a headless sway desktop running Cordial and one macro. The macro sees the game through `beehive-capture` and plays it through Cordial's control socket. Everything inside talks over Unix sockets or loopback; the browser only ever reaches the hub. [docs/development.md](docs/development.md) has the details.

## Getting started

### Prerequisites

* x86-64 Linux with Docker, or Docker Desktop on Windows with the WSL 2 backend.
* About 2 GB of memory per account. Natro uses about 200 MB less than Fuzzy, and its Wine takes about 130 MB on disk per account.
* A GPU is strongly recommended.

> [!IMPORTANT]
> Without a GPU, Roblox renders on the CPU and takes about 4 cores per account.

### Run

```bash
docker run -d --name beehive --restart unless-stopped \
  -p 127.0.0.1:8080:8080 -v beehive:/data \
  --device /dev/dri --group-add "$(getent group render | cut -d: -f3)" \
  ghcr.io/mathiasdevelopes/beehive:latest
```

Open http://127.0.0.1:8080, enter the setup code from `docker logs beehive`, and choose a password.

### Run with Compose

```bash
cp .env.example .env
docker compose up -d
```

To use the GPU, set these two lines in `.env` once:

```bash
COMPOSE_FILE=compose.yaml:compose.gpu.yaml   # NVIDIA: compose.yaml:compose.nvidia.yaml
RENDER_GID=989                               # getent group render | cut -d: -f3
```

To build the image from a checkout instead of pulling it: `docker compose up -d --build` (the first build takes a while).

### Windows (Docker Desktop)

BeeHive runs in Docker Desktop with the WSL 2 backend and can draw the game on any GPU there. In `.env`:

```bash
COMPOSE_FILE=compose.yaml;compose.wsl.yaml
```

Windows separates the files with `;`. Leave out `RENDER_GID`, `--device /dev/dri` and `--group-add`: they are for Linux.

* The Windows side needs a current GPU driver and `wsl --update`. Nothing goes inside WSL.
* On a laptop with two GPUs, add `MESA_D3D12_DEFAULT_ADAPTER_NAME=NVIDIA` (or `AMD`, `Intel`) to pick the card.
* When it works, `docker compose logs beehive` says `graphics: the GPU through DirectX (Windows)` and each account's **Overview** shows Graphics: GPU (DirectX, Windows). If it says the libraries are missing, `compose.wsl.yaml` is not in `COMPOSE_FILE`.
* Give WSL 2 enough room with `memory=` and `processors=` in `%UserProfile%\.wslconfig`, then `wsl --shutdown` and restart Docker Desktop.
* Keep `/data` on the Docker volume. A bind mount from a Windows folder is slow, and Natro may not be allowed to load its DLL from it.

<details>
<summary>How the GPU is reached on Windows</summary>

WSL 2 has no Linux GPU driver. It offers the card through DirectX (`/dev/dxg`) and its own libraries in `/usr/lib/wsl`, which `compose.wsl.yaml` passes in. Roblox draws with OpenGL ES, and Mesa's DirectX driver runs that on the card. The desktop around the game, and copying each frame back from the card, stay on the CPU, so expect more CPU use than on Linux with the same card, but far less than without a GPU. BeeHive asks Mesa for that driver by name, because left to choose, Mesa picks its CPU renderer. If the driver can't start, BeeHive moves the game to the CPU and the account's **Overview** says so.

</details>

## Usage

1. **Add an account** in the dashboard and give it a name.
2. **Sign in** to Roblox on the account's screen. The first time, BeeHive downloads Roblox before the sign-in screen appears.
3. Under **Macro**, pick Fuzzy Macro or Natro Macro, choose fields and settings, and press **Start macro**. Roblox only runs while the macro is on: starting the macro opens the game, stopping it closes the game.
4. To play on a **private server**, paste its link (or a roblox.com share link) under **Macro → Server**. A running game moves there; otherwise it opens there next time.

> [!NOTE]
> One macro plays an account at a time. You can switch while the macro is stopped; each macro keeps its own settings, and **Account → Start over** resets only the one in use. Natro reads its settings when it starts, so they change only while it is stopped.

Your own Natro patterns and paths (`.ahk`) go under **Macro → Patterns & paths**. They are shared by every Natro account and join Natro when it next starts.

> [!CAUTION]
> Patterns and paths are code that Natro runs. Only add files from people you trust.

## Configuration

All optional, as environment variables (`-e NAME=value`, or `.env` with Compose). [.env.example](.env.example) lists them all.

| Variable | Default | What it does |
|---|---|---|
| `BEEHIVE_RESOLUTION` | `1920x1080` | Game size. The macro is tuned for 1080p. |
| `BEEHIVE_FPS` | `30` | Frame cap per account. |
| `BEEHIVE_GRAPHICS` | `lean` | Graphics flags: `lean`, `aggressive` (check detections), `off`. |
| `BEEHIVE_GRAPHICS_BACKEND` | `auto` | `auto`, `vulkan` or `gles`. |
| `BEEHIVE_UPDATE_HOURS` | `6` | How often to look for a new Roblox build. |
| `BEEHIVE_COOKIE_SECURE` | `0` | `1` when a TLS reverse proxy serves the dashboard. |
| `BEEHIVE_BIND`, `BEEHIVE_PORT` | `127.0.0.1`, `8080` | Compose only: where the dashboard listens on the host. |

> [!WARNING]
> For Natro, `/data` must allow programs to run from it. A Docker volume does; a bind mount from a `noexec` filesystem does not.

## Updating

* **Roblox** updates by itself, as described above.
* **BeeHive:** `docker pull ghcr.io/mathiasdevelopes/beehive:latest`, then recreate the container. The `/data` volume keeps everything.

## Security

* The dashboard is the only port. Keep it on `127.0.0.1` and use a VPN or TLS reverse proxy to reach it from elsewhere.
* One admin password (argon2id). Login locks for a while after 8 failures.
* The container runs as a non-root user with a read-only root filesystem and no capabilities.
* Everything in the image is pinned and checked when it is built: Cordial's release by hash and Sigstore signature, source by commit, packages by version.

> [!WARNING]
> The `/data` volume holds each account's Roblox session. Treat it like a password.

## Status

Tested: the image's pieces build, the unit tests pass, and the dashboard's sign-in, accounts and live updates work.

Not yet tested against a live Roblox session:

* Signing in and playing in one desktop session, on a GPU and on the CPU.
* The macro's detections on the Android client, and its input through Cordial (camera turns most of all).
* Reading the screen through `beehive-capture` on a GPU desktop (tested on a CPU desktop only).
* Moving a running game to another server with a link (without a restart). If the game doesn't move within 90 seconds, BeeHive restarts it on the new server.
* Rolling back when a Roblox update breaks Cordial.
* Docker Desktop on Windows, and the game on its GPU through DirectX. Built from Mesa's source and WSL's and Docker's documentation; the hub's side is unit tested, but no Windows PC has run it yet.
* Natro Macro playing a whole session: its pictures match the live game (checked on a screenshot from a live account), and its input, screen reads, start, pause, stop and rejoins work against stand-ins, but not yet its gathering, movement timing and CPU use in a real game.

## Development

```bash
just test    # fmt check, clippy, unit tests (before every commit)
just build   # the image
just up      # run it
```

[docs/development.md](docs/development.md) covers the architecture, the layout and the patch workflow; [docs/natro.md](docs/natro.md) covers Natro in Wine.

---

Cordial is GPL-3.0, Fuzzy Macro is BSD-3, Natro Macro is GPL-3.0 and Wine is LGPL-2.1. Our patches to each, in `patches/`, are offered under that project's licence. Use a Roblox account you can afford to lose: Bee Swarm Simulator's developer has tolerated input-only macros, but Roblox's terms still apply.
