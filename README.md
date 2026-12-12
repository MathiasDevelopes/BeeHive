<!-- prettier-ignore -->
<div align="center">

<img src="hub/web/static/icon.svg" alt="" align="center" height="96" />

# BeeHive

*Bee Swarm Simulator macros for many Roblox accounts, in one container*

[![Build Status](https://img.shields.io/github/actions/workflow/status/MathiasDevelopes/BeeHive/image.yml?style=flat-square&label=Build)](https://github.com/MathiasDevelopes/BeeHive/actions)
[![Image](https://img.shields.io/badge/ghcr.io-beehive-f5b324?style=flat-square&logo=docker&logoColor=white)](https://github.com/MathiasDevelopes/BeeHive/pkgs/container/beehive)
[![Rust](https://img.shields.io/badge/Rust-hub-b7410e?style=flat-square&logo=rust&logoColor=white)](hub)

[Features](#features) • [Getting started](#getting-started) • [Usage](#usage) • [Configuration](#configuration) • [How it works](#how-it-works)

![The hive: one card per account, each with its game, macro state and resources](docs/screenshots/hive.webp)

</div>

BeeHive runs a Bee Swarm Simulator macro for each of your Roblox accounts, all in one Docker container behind one dashboard. It downloads Roblox for you, keeps it updated, and gives every account its own headless screen, game and macro. No Windows, no display.

> [!TIP]
> Pick the macro per account: [Fuzzy Macro](https://github.com/Fuzzy-Team/Fuzzy-Macro), patched for Linux, or [Natro Macro](https://github.com/NatroTeam/NatroMacro), running in a small Wine of our own.

## Features

- **Many accounts, one container**: each account gets its own desktop, game and macro, restarted for you if they fall over.
- **One dashboard**: add accounts, sign in on a live screen, and set the macro in its own layout.
- **Statistics**: honey per hour, honey made, uptime, quests and kills for every account and the whole hive, kept for 60 days, the same for both macros.
- **Roblox kept current**: checked against Roblox's signature, with a rollback if a new build won't start.
- **GPU or CPU**: Intel, AMD and NVIDIA on Linux, any card on Windows through DirectX.
- **Private servers**: paste a link and a running game moves there.
- **Locked down**: one loopback port, non-root, read-only, and every dependency pinned and verified.

<table>
  <tr>
    <td><img src="docs/screenshots/overview.webp" alt="An account's overview: the live game, its status and resources" /></td>
    <td><img src="docs/screenshots/macro.webp" alt="The Macro tab: Fuzzy Macro's fields and gather settings" /></td>
  </tr>
</table>

<sub>Screenshots use made-up accounts; the game picture is a stand-in.</sub>

## Getting started

You need x86-64 Linux with Docker (or Docker Desktop on Windows), about 2 GB of memory per account, and ideally a GPU.

```bash
docker run -d --name beehive --restart unless-stopped \
  -p 127.0.0.1:8080:8080 -v beehive:/data \
  --device /dev/dri --group-add "$(getent group render | cut -d: -f3)" \
  ghcr.io/mathiasdevelopes/beehive:latest
```

Open http://127.0.0.1:8080, enter the setup code from `docker logs beehive`, and choose a password.

> [!IMPORTANT]
> Without a GPU, Roblox renders on the CPU and takes about 4 cores per account.

<details>
<summary><b>With Docker Compose</b></summary>

Copy `.env.example` to `.env`, set the GPU lines once, then `docker compose up -d`:

```bash
COMPOSE_FILE=compose.yaml:compose.gpu.yaml   # NVIDIA: compose.yaml:compose.nvidia.yaml
RENDER_GID=989                               # getent group render | cut -d: -f3
```

To build from a checkout instead: `docker compose up -d --build`.

</details>

<details>
<summary><b>On Windows (Docker Desktop)</b></summary>

Use the WSL 2 backend and set this in `.env` (Windows separates the files with `;`):

```bash
COMPOSE_FILE=compose.yaml;compose.wsl.yaml
```

- Update your GPU driver and run `wsl --update`. Nothing goes inside WSL.
- On a laptop with two GPUs, add `MESA_D3D12_DEFAULT_ADAPTER_NAME=NVIDIA` (or `AMD`, `Intel`).
- Give WSL 2 enough memory and processors in `%UserProfile%\.wslconfig`.
- Keep `/data` on the Docker volume, not a Windows folder.

Each account's **Overview** shows Graphics: GPU (DirectX, Windows) when the card is in use.

</details>

## Usage

1. **Add an account** in the dashboard and give it a name.
2. **Sign in** to Roblox on the account's screen. The first time, BeeHive downloads Roblox first.
3. Under **Macro**, pick Fuzzy or Natro, choose your fields and settings, and press **Start macro**. Roblox runs only while the macro does.
4. For a **private server**, paste its link under **Macro → Server**.

> [!NOTE]
> You can switch macros while the macro is stopped; each keeps its own settings. Natro's own patterns and paths (`.ahk`) go under **Macro → Patterns & paths**. They are code, so only add files from people you trust.

To update BeeHive, `docker pull ghcr.io/mathiasdevelopes/beehive:latest` and recreate the container (with Compose: `docker compose pull && docker compose up -d`). The `/data` volume keeps everything. The dashboard says when a new version is out.

## Configuration

All optional, as environment variables or in `.env`. See [.env.example](.env.example).

| Variable | Default | Description |
|---|---|---|
| `BEEHIVE_RESOLUTION` | `1920x1080` | Game size; the macros are tuned for 1080p |
| `BEEHIVE_FPS` | `30` | Frame cap per account |
| `BEEHIVE_GRAPHICS` | `lean` | Graphics flags: `lean`, `aggressive`, `off` |
| `BEEHIVE_UPDATE_HOURS` | `6` | How often to look for a new Roblox build |
| `BEEHIVE_VERSION_CHECK` | `1` | `0` stops asking GitHub whether a new BeeHive is out |
| `BEEHIVE_COOKIE_SECURE` | `0` | `1` behind a TLS reverse proxy |

> [!WARNING]
> `/data` holds each account's Roblox session: treat it like a password. Keep the dashboard on `127.0.0.1` and reach it from elsewhere through a VPN or TLS reverse proxy.

## How it works

<div align="center">
  <img src="docs/architecture.svg" alt="From container to honey" width="100%" />
</div>

A Rust hub owns the dashboard, the accounts and the Roblox builds. Each account is a headless desktop running Roblox through [Cordial](https://github.com/luohoa97/cordial) and one macro, which reads the game's frames and plays it through Cordial's input socket. To work on BeeHive, read [AGENTS.md](AGENTS.md), [CODERULES.md](CODERULES.md) and [docs/development.md](docs/development.md).

---

<sub>Cordial and Natro Macro are GPL-3.0, Fuzzy Macro is BSD-3 and Wine is LGPL-2.1; our patches in `patches/` follow each project's licence. Use an account you can afford to lose: Roblox's terms still apply.</sub>
