# BeeHive

Runs Bee Swarm Simulator macros for one or more Roblox accounts, in one container.

* **Roblox:** [Cordial](https://github.com/luohoa97/cordial) (GPL-3.0), which runs Roblox's official Android client natively on Linux.
* **Macros**, one per account, your choice:
  * [Fuzzy Macro](https://github.com/Fuzzy-Team/Fuzzy-Macro) (BSD-3), patched to run on Linux.
  * [Natro Macro](https://github.com/NatroTeam/NatroMacro) (GPL-3.0), the Windows macro, in a small Wine of our own that shows it the game and passes its input on. No Windows, no display.

BeeHive downloads Roblox for you, keeps it updated, and gives every account its own screen, game and macro behind one dashboard.

## Run

```bash
docker run -d --name beehive --restart unless-stopped \
  -p 127.0.0.1:8080:8080 -v beehive:/data \
  --device /dev/dri --group-add "$(getent group render | cut -d: -f3)" \
  ghcr.io/mathiasdevelopes/beehive:latest
```

Open http://127.0.0.1:8080 and enter the setup code from `docker logs beehive`, then choose a password.

With Compose: `docker compose up -d`. For the GPU, copy `.env.example` to `.env` and set two lines once, then `docker compose up -d` uses the card:

```bash
COMPOSE_FILE=compose.yaml:compose.gpu.yaml
RENDER_GID=989
```

For NVIDIA, use `COMPOSE_FILE=compose.yaml:compose.nvidia.yaml`. `RENDER_GID` is the output of `getent group render | cut -d: -f3`.

To build the image from this checkout instead of pulling it: `docker compose up -d --build` (takes a while the first time).

## Add an account

1. **Add an account** in the dashboard and give it a name.
2. Sign in to Roblox on the account's screen. The first time, BeeHive downloads Roblox before the sign-in screen appears.
3. Under **Macro**, pick Fuzzy Macro or Natro Macro, choose fields and settings, and press **Start macro**. Roblox only runs while the macro is on: starting the macro opens the game, stopping it closes the game.
   One macro plays an account at a time. You can switch while the macro is stopped; each macro keeps its own settings, and **Account → Start over** resets only the one in use. Natro's settings change while it is stopped (it reads them when it starts).
   Your own Natro patterns and paths (`.ahk`) go under **Macro → Patterns & paths**. They are for every Natro account and join Natro when it next starts. They are code that Natro runs, so only add files from people you trust.
4. To play on a private server, paste its link (or a roblox.com share link) under **Macro → Server**. A running game moves there; otherwise it opens there next time.

## Requirements

* x86-64 Linux with Docker.
* A GPU (Intel or AMD; NVIDIA: `compose.nvidia.yaml`) is strongly recommended. Without one, Roblox renders on the CPU and takes about 4 cores per account.
* About 2 GB of memory per account. Natro uses about 200 MB less than Fuzzy, and its Wine takes about 130 MB on disk per account.
* For Natro, `/data` must allow programs to run from it (a Docker volume does; a bind mount from a `noexec` filesystem does not): Natro loads a DLL from its own folder.

## Updates

* **Roblox** updates by itself: BeeHive looks for a new build every 6 hours and checks Roblox's signature before using it. If a new Roblox build doesn't start, that account goes back to the build it ran before.
* **BeeHive:** `docker pull ghcr.io/mathiasdevelopes/beehive:latest`, then recreate the container. The `/data` volume keeps everything.

## Settings

Optional, as environment variables (`-e NAME=value`, or `.env` with Compose):

| Variable | Default | What it does |
|---|---|---|
| `BEEHIVE_RESOLUTION` | `1920x1080` | Game size. The macro is tuned for 1080p. |
| `BEEHIVE_FPS` | `30` | Frame cap per account. |
| `BEEHIVE_GRAPHICS` | `lean` | Graphics flags: `lean`, `aggressive` (check detections), `off`. |
| `BEEHIVE_UPDATE_HOURS` | `6` | How often to look for a new Roblox build. |
| `BEEHIVE_COOKIE_SECURE` | `0` | `1` when a TLS reverse proxy serves the dashboard. |

## Security

* The dashboard is the only port. Keep it on `127.0.0.1` and use a VPN or TLS reverse proxy to reach it from elsewhere.
* One admin password (argon2id). Login locks for a while after 8 failures.
* The `/data` volume holds each account's Roblox session. Treat it like a password.
* The container runs as a non-root user with a read-only root filesystem and no capabilities.
* Everything in the image is pinned and checked when it is built: Cordial's release by hash and Sigstore signature, source by commit, packages by version.

## Status

Tested here: the image's pieces build, the unit tests pass, and the dashboard's sign-in, accounts and live updates work.
Not yet tested against a live Roblox session:

* Signing in and playing in one desktop session, on a GPU and on the CPU.
* The macro's detections on the Android client, and its input through Cordial (camera turns most of all).
* Reading the screen through `beehive-capture` on a GPU desktop (tested on a CPU desktop only).
* Moving a running game to another server with a link (without a restart). If the game doesn't move within 90 seconds, BeeHive restarts it on the new server.
* Rolling back when a Roblox update breaks Cordial.
* Natro Macro playing a whole session: its pictures match the live game (checked on a screenshot from a live account), and its input, screen reads, start, pause, stop and rejoins work against stand-ins, but not yet its gathering, movement timing and CPU use in a real game.

## Development

`docs/development.md` covers the layout, the patch workflow and the tests. In short: `just test`, `just build`, `just up`.

## Licences and terms

Cordial is GPL-3.0, Fuzzy Macro is BSD-3, Natro Macro is GPL-3.0 and Wine is LGPL-2.1. Our patches to each, in `patches/`, are offered under that project's licence.
Use a Roblox account you can afford to lose. Bee Swarm Simulator's developer has tolerated input-only macros, but Roblox's terms still apply.
