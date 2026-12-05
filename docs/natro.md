# Natro Macro as a second macro (spike)

Status: spike + test image, 2026-12-05. Natro runs headless under a patched Wine 11.23 in the
cloud container, against stand-ins for beehive-capture and Cordial. Nothing here
is wired into the hub or the image yet, and nothing has run against a live game.

## Try it on your machine (test image)

```bash
just natro-build                                  # beehive:dev, then beehive:natro on top (Wine: ~6 min on 4 cores)
BEEHIVE_IMAGE=beehive:natro just up
```

In the dashboard, turn the account's macro on and wait until it plays, then
stop Fuzzy in the Macro tab so only one macro drives the game. Then:

```bash
docker compose exec -it beehive natro-test check <account>   # looks only, sends no input
docker compose cp beehive:/data/natro-test/<account>/check/natro-sees.png .
docker compose exec -it beehive natro-test run <account>     # Natro plays; type start, pause, stop; Ctrl-C ends it
docker compose exec beehive natro-test reset <account>       # forget Wine and Natro's settings for that account
```

`check` prints whether Natro's screen reads work, how fast they are, and whether
Natro finds the pollen bar at the top of the game (the first thing its Start
needs). `natro-sees.png` is the whole screen as Natro reads it. `run` shows
Natro's status lines; it uses Natro's default settings unless you edit
`/data/natro-test/<account>/natro/settings/nm_config.ini`. While testing, the
hub does not react to Natro's reconnects: rejoin from the dashboard.

## Idea

Natro Macro (AutoHotkey v2, GPL-3.0) expects Windows: a window called "Roblox"
from `RobloxPlayerBeta.exe`, a screen to read with GDI, and SendInput. Our game is
a Linux process on a Wayland desktop. So we fake the Windows side and share
everything else:

```
Natro (AutoHotkey32.exe, unchanged except no update check)
  │  reads the screen: BitBlt/StretchBlt/GetPixel on GetDC(0)   ─┐
  │  sends input: SendInput / keybd_event / mouse_event          │ patched win32u.so
  │  finds the game: WinExist("Roblox ahk_exe RobloxPlayerBeta.exe")
  ▼                                                              ▼
Wine 11.23, Graphics=null (no X, no Wayland)        beehive-capture socket  (the same one Fuzzy uses)
  ├ RobloxPlayerBeta.exe  (beehive-natro.c: an empty  Cordial control socket (the same one Fuzzy uses)
  │   "Roblox" window; tells the bridge the link it was started with)
  └ beehive-natro.exe     (beehive-natro.c: the hub's end, stdin/stdout)
```

Wine never draws or connects to a display. Screen reads and input go straight
from Wine's Unix side (win32u.so) to the sockets Fuzzy already uses, so Natro
sees and drives the game exactly as Fuzzy does, with no new service.

## Pieces

| What | Where | Size |
|---|---|---|
| Screen reads from beehive-capture, SendInput to Cordial, screen size = game size. Off unless `BEEHIVE_CAPTURE_SOCKET` / `BEEHIVE_DEVCTL_SOCKET` / `BEEHIVE_RESOLUTION` are set | `patches/wine/0001` (`dlls/win32u/beehive.c` + 4 hooks) | ~300 lines |
| `GetDurationFormatEx`, missing in Wine; Natro formats every timer with it and stops without it | `patches/wine/0002` (kernelbase) | ~90 lines, upstreamable |
| No release check at start (BeeHive never runs downloaded code) | `patches/natro/0001` | 3 lines |
| The fake game window and the hub's end | `docker/natro/beehive-natro.c` (one PE, two names) | ~250 lines |
| Spike tests: fake capture + fake Cordial, AutoHotkey checks, hub stand-in | `docker/natro/test/` | |
| The Wine modules we build | `docker/natro/wine-modules.txt` | ~150 of ~860 |

Prefix setup (once per account): `wineboot -i`, then
`HKCU\Software\Wine\Drivers Graphics=null` and
`HKLM\Software\Classes\roblox\shell\open\command = "C:\beehive\RobloxPlayerBeta.exe" "%1"`
(Natro reads `HKCR\roblox`, which Wine serves from HKLM). Natro then reports
"Web Version" and starts.

## Measured (4 vCPU cloud container, fake game picture)

* Seeing: built-in `PixelGetColor`, `PixelSearch`, `ImageSearch`, and Natro's
  `Gdip_BitmapFromScreen` + `Gdip_ImageSearch` all return the right pixels and
  positions. 1080p grab ~20 ms (the Python fake is the slow part), single pixel ~0.1 ms.
* Acting: `Send "{w down}"`, scan codes, extended keys (PgUp, arrows), MouseMove,
  left/right click and wheel arrive at Cordial as `key down 17`, `key down 104`,
  `move x y`, `down x y 1`, `scroll x y -1`. F13+ (Natro's internal signals) stay in Wine.
* Natro through the bridge: starts, `start` / `pause` / `stop` from stdin work
  (Natro's own remote-control message 0x5550), Stop reloads the script and the
  bridge follows the new process, Natro's reconnect opens `roblox://placeID=...`,
  which reaches the hub as `game join roblox://placeID=1537690962`. Natro's main
  loop then presses Esc/R/Enter and PgDn at the fake game.
* Cost per account: ~190 MB PSS (Wine services ~110 MB of RSS, Natro's four
  scripts ~165 MB RSS); ~15 % of one core while paused, half of it wineserver
  (AutoHotkey polls windows and keys, and each poll is a wineserver round trip).
  Fuzzy: 360-780 MB RSS. Roblox itself is ~1.2 cores either way.
* Wine: only the ~150 modules in `docker/natro/wine-modules.txt` are built (Natro
  loads 90; the rest is what prefix setup and the build need), every other one of
  ~860 is disabled in configure. Both architectures (Natro runs one script as 64-bit).

  | | all of Wine | minimal |
  |---|---|---|
  | build, 4 cores | ~35 min | ~6 min |
  | installed, stripped | 527 MB | 147 MB |
  | fresh prefix per account | 504 MB | 128 MB |
  | test image on top of its base | ~840 MB | ~320 MB |

## Not known until a live game

1. Natro's image assets against Cordial's client. Fuzzy runs its Windows UI
   branches on our client, which is a good sign, but Natro's templates are tight
   ("Unable to detect in-game GUI offset" on the fake picture is expected).
2. Natro's movement timing with input going through Cordial (one short socket
   connection per event, as Fuzzy does).
3. CPU while gathering (the fake picture keeps Natro in its reset loop).

## Hub plan (not built)

* **One macro per account, chosen per account.** `accounts.json` gets
  `macro: "fuzzy" | "natro"`. Changing it needs the macro off. Each macro keeps
  its own state under the account (`macro/fuzzy/`, `macro/natro/`), so switching
  back keeps settings, and "reset macro" deletes only that folder: a clean slate.
* **Natro's processes:** `procs::Managed` runs `wine C:\beehive\beehive-natro.exe <natro>`
  with `WINEPREFIX` = the account's prefix and the three `BEEHIVE_*` variables from
  `Config`. Stopping the macro ends the account's Wine session (`wineserver -k` on
  that prefix): one wineserver per account, nothing shared, nothing left behind.
* **Bridge events, same meaning as Fuzzy's hub.sock requests:**
  `game join <link>` → `normalize_join_link` (needs `linkcode` accepted as `linkCode`,
  Natro writes it lowercase) then start or join; `game stop` → stop Roblox;
  `exit` → restart with back-off.
* **Dashboard Macro tab for both:** one shape for the common part (run state,
  status line, log, Start / Pause / Stop). Natro's status and log come from
  `settings\debug_log.txt` (on by default). Settings: Fuzzy's come from macro.sock
  as now; Natro's are `settings\nm_config.ini`, written by the hub while the macro
  is stopped and read by Natro at start, with a hand-made layout for the fields
  people change (fields, patterns, sizes, boosts).
* **Image:** Wine as one more pinned, patched source build (WineHQ's git by release tag, checked against its commit,
  `patches/wine`), Natro by commit with `patches/natro`, beehive-natro.exe built
  with mingw in the same stage. Per-account prefixes could link `system32`/`syswow64`
  to a read-only template prefix in the image instead of 128 MB copies (to verify).
