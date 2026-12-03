# Working on BeeHive

## How it fits together

One container. One Python process, the **hub**, owns everything and is the only
thing with a port. Each account is a few child processes the hub starts and
restarts (`procs.Managed`):

```
browser ──:8080──▶ hub (hub/beehive)
                    ├ web.py      dashboard, API, live screen relay, login
                    ├ hub.py      accounts (/data/hub/accounts.json), live snapshot over SSE
                    ├ roblox.py   runs beehive-fetch: Roblox build store shared by all accounts
                    └ account.py  one per account:
                         desktop  sway, headless (GPU render node when /dev/dri is passed in)
                         roblox   Cordial: the launcher (sign-in) or --play (in the game)
                         macro    Fuzzy Macro; talks back over the account's 0600 Unix socket
                         screen   wayvnc, only while someone watches
```

There is no X server. While playing, Roblox fills the desktop with no title
bar, and the macro (patches/fuzzy, `platformLinux.py` and
`controls/linuxInput.py`):

* **sees** the game with grim (wlr-screencopy from sway), ~20-27 ms per 1080p
  frame on the CPU;
* **acts** through Cordial's control socket (`CORDIAL_DEV_CONTROL`, in the
  account's run directory): Cordial passes moves, clicks, keys and scrolls
  straight to the game's own input entry points. Camera turns use `rel`, a
  verb patches/cordial adds, because Roblox reads them as deltas.

An account's phase comes from what is on disk, not from a mode someone set:
no build → `waiting`, no saved session → `sign_in`, otherwise `playing`.
Signing in and playing happen in the same desktop session.

All internal communication is local: Unix sockets and loopback only. The
browser never reaches a process other than the hub.

## Layout

| Path | What |
|---|---|
| `hub/beehive/` | the hub (aiohttp, async throughout) |
| `hub/web/` | the dashboard: Preact + htm, no build step |
| `hub/config/cordial/` | FastFlag profiles |
| `fetch/` | `beehive-fetch`, Rust, on Cordial's own `cordial-update` crate |
| `patches/fuzzy/`, `patches/cordial/` | our changes to upstream, as `git format-patch` files |
| `docker/Dockerfile` | the one image |
| `tests/` | unit tests, no Docker or display needed |

## Commands

```bash
just test                 # compile + unit tests (run before every commit)
just build                # the image. Behind a TLS proxy: BEEHIVE_BUILD_CA=... BEEHIVE_BUILD_NETWORK=host
just up / down / logs
just patch-setup fuzzy    # .work/fuzzy = upstream@pin + our patches as commits
just patch-refresh fuzzy  # write those commits back to patches/fuzzy/
just patch-check fuzzy    # do the patches still apply to the pinned commit?
just cordial-bump <version> <sha256> <commit>
```

## Bumping Cordial

When Roblox updates past what Cordial supports, accounts roll back to the
build they ran before and the dashboard says an update is needed. Once Cordial
has a release that loads the new Roblox, `just cordial-bump` moves the image,
`fetch/Cargo.toml` and `patches/cordial` to it together. A new image clears the
automatic rollbacks, so accounts try the newest Roblox again.
