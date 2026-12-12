# Working on BeeHive

## How it fits together

One container. One Rust process, the **hub** (`hub/`, the `beehive` binary),
owns everything and is the only thing with a port. Each account is a few child
processes the hub starts and restarts (`procs::Managed`):

```
browser ──:8080──▶ hub (hub/beehive)
                    ├ web.rs      dashboard, API, live screen relay, login (auth.rs)
                    ├ hub.rs      accounts (/data/hub/accounts.json), live snapshot over SSE
                    ├ roblox.rs   runs beehive-fetch: Roblox build store shared by all accounts
                    └ account.rs  one per account: its phase, commands and status
                         (account/desktop.rs, account/game.rs, account/ipc.rs; cordial/, macros.rs)
                         desktop  sway, headless (GPU render node when /dev/dri is passed in),
                                  with its seat, capture service and sound server (desktop.rs)
                         roblox   Cordial: the launcher (sign-in) or --play (in the game) (game.rs);
                                  on Windows (/dev/dxg + /usr/lib/wsl) its OpenGL ES goes to the
                                  GPU through Mesa's d3d12 driver, the desktop stays on pixman
                         macro    one of (macros.rs), chosen per account while the macro is off:
                                  Fuzzy Macro, headless: macro.sock (hub → macro), hub.sock (macro → hub)
                                  Natro Macro in our Wine: beehive-natro.exe's stdin and stdout
                         screen   wayvnc, only while someone watches
```

There is no X server. While playing, Roblox fills the desktop with no title
bar, and the macro (patches/fuzzy, `platformLinux.py` and
`controls/linuxInput.py`):

* **sees** the game through `beehive-capture` (fetch/src/bin), one per
  account: it keeps one wlr-screencopy connection and one shared-memory
  buffer open and sends raw pixels (as the desktop gives them) over a Unix socket
  (`BEEHIVE_CAPTURE_SOCKET`), one connection per macro thread. Measured on a
  headless sway on the CPU, a 1080p frame takes 17 ms and ~10 ms of CPU in
  all, where starting grim per picture took 36 ms and ~33 ms of CPU; small
  regions (the macro polls single pixels) went from ~8 to ~3 ms of CPU. If
  the service is missing, the macro falls back to grim;
* **acts** through Cordial's control socket (`CORDIAL_DEV_CONTROL`, in the
  account's run directory): Cordial passes moves, clicks, keys and scrolls
  straight to the game's own input entry points. Camera turns use `rel`, a
  verb patches/cordial adds, because Roblox reads them as deltas.

An account's phase comes from what is on disk plus one switch, the macro:
no build → `waiting`, no saved session → `sign_in`, macro off → `ready`
(Roblox is not running), macro on → `playing`. Signing in and playing happen
in the same desktop session.

The hub owns every process; the macro decides when the game should run, and
asks. Fuzzy has no web UI here: it runs headless and answers JSON lines on
`macro.sock` (status, start, stop, pause, resume, settings, set, set_field,
switch_profile, logs). The dashboard's Macro tab is built on those. The other
way, Fuzzy asks the hub over `hub.sock` (with its per-start token) whether
its game runs, and to start, stop or rejoin it; a stop from the macro holds the
game closed until it asks again. `Account.activity()` is the one answer to "what is this account
doing", and the UI only displays it.

Join links are checked by `normalize_join_link` (roblox.com game, private
server and share links). While the game runs, the hub sends the link to
Cordial's control socket as `join <url>` (a verb patches/cordial adds), which
hands it to the running game like a clicked link; if the game hasn't joined
within 90 seconds, the hub restarts Roblox on that link. A game that is still
loading, or on Roblox's home screen, is restarted on the link at once: signed
in, the engine ignores a link published there.

Cordial's client runs outside the launcher's process group and outlives it on
purpose, so stopping the `roblox` process alone leaves the game running and
holding the profile. `Account::stop_roblox` therefore also closes whatever
still has `<profile>/.lock` open (`cordial::control::close_client`), and every start
does the same first. Without it, each restart failed with "profile ... is
already open in another Cordial client" until the old client died by itself.

The engine reads its flag cache (`<profile>/data/cache/cache/flag_cache.dat`)
once and deletes it, and writes a new one only after a game has played for a
while. A start without one waits for Cordial to hand it the flags and restarts
its app shell about a second in; if the join link has started a join by then,
that restart tears it down and the engine freezes (Cordial issue 92, the hub's
`Load::Frozen` restart). So every start first keeps a copy of the cache, or puts
the copy back when the engine has burned it (`cordial::profile::keep_flag_cache`).

All internal communication is local: Unix sockets and loopback only. The
browser never reaches a process other than the hub.

### The macros

`macros.rs` is the one place that asks which macro plays an account. The account
and the web handlers call `Macros` with the account's `MacroKind` (start, stop,
command, run state, summary, report, settings, set, logs, folder), and
`MacroKind::runs_in` says in which phases a macro's process runs. What a macro
does differently stays in its own module (`fuzzy.rs`, `natro.rs`); Fuzzy's
fields and profiles are its own routes. The capture socket belongs to the
account: both macros and the honey reader read the screen through it.

Adding a macro: its module, a `MacroKind` variant and its arms in `Macros`, an
entry in `MACROS` (`lib.js`) and in `SETTINGS` (`app.js`) with its settings
page, its image stage in the Dockerfile, and its patches.

### Natro Macro

Natro is AutoHotkey for Windows. It runs unchanged but for three small patches
(`patches/natro`: no update check; tell the hub its status and run state; upstream's
newer GUI-offset check) in a
Wine we build with only the ~150 modules it needs (`docker/natro/wine-modules.txt`)
and run with no display driver at all. Two Wine patches (`patches/wine`) make
that work: in `win32u`, reads of the screen DC come from the account's
`beehive-capture` (the last picture serves reads inside it for 30 ms, as a GPU
desktop paces captures to its refresh) and `SendInput` goes to Cordial's
control socket, the same two sockets Fuzzy uses; and `GetDurationFormatEx`,
which Wine lacks and Natro needs.

The hub starts one Windows program per account, `beehive-natro.exe`
(`docker/natro/beehive-natro.c`). It starts Natro, passes `start`, `pause`
and `stop` from its stdin to Natro's own remote-control message, and prints
what Natro says and does on stdout. Under its second name,
`RobloxPlayerBeta.exe`, it is the "Roblox" window Natro looks for and the
`roblox://` handler Natro opens to (re)join: it hands the link to the bridge,
which prints `game join <link>`; when Natro closes that window, `game stop`.
`account::ipc` turns those and Fuzzy's join and stop requests into the same
`MacroRequest`, which `Account::on_macro` acts on.

Natro runs only while the account plays. Each account has its own prefix and
Natro copy under `/data/accounts/<name>/natro` and so its own wineserver;
stopping the macro runs `wineserver -k` for that prefix. Natro's settings are
`settings/nm_config.ini`, which it reads when it starts: the dashboard writes
it while Natro is not running, from the settings in
`hub/web/static/macro/natro.json` (hand-made, with Natro's defaults).

### Statistics

The hub keeps the statistics itself, the same way for both macros
(`history.rs`). Once a minute, on the minute, `Hub::sample_all` takes a
`Sample` of every account:

* what it was doing (its activity key) and whether its Start was on, so uptime
  is "minutes the macro played / minutes it should have";
* the **honey** on the game's counter, which the hub reads itself while the
  macro plays (`honey.rs`). One reader serves every account:
  `hub/reader/beehive-read.py`, run with the image's Python and the same
  RapidOCR Fuzzy uses, but only its recognition model on the counter's
  245×36 region (about 20 ms). It takes the picture from the account's
  `beehive-capture` in whatever pixel format the desktop sends (BGRA on the
  CPU, BGR888 on an NVIDIA GPU), answers over stdin/stdout, and stops when no
  account plays. Why a read fails is logged once and shown on the Stats tab;
* the macro's running **totals** for its session (quests, bosses, Vicious
  Bees, bugs, planters, disconnects, gathering and converting seconds): Fuzzy
  posts them with its backpack to `hub.sock`'s `/local/stats` each minute
  (`platformLinux.reportStats`); for Natro the hub reads `[Status]` in its
  `nm_config.ini`, which Natro keeps up to date as it plays. Natro writes its
  gathering and converting seconds there only on Stop, so the hub times those
  itself from Natro's status line (`Gathering: …`, `Converting: …`);
* what the macro does in the game: when it last did each timed thing (Wealth
  Clock, dispensers, bosses, bug runs; a time that moves on counts as one more,
  stored as `done`), the loot it saw (`items`, Fuzzy's item monitor), how much
  of the minute each watched buff was up (`buffs`, Fuzzy's hourly-report
  buffs), and, not kept but shown as "now", its planters and quests. Fuzzy
  sends these in the same `/local/stats` post (`timings.txt`, the item monitor,
  `loadReportPlanterData`); for Natro the hub reads `[Collect]`, `[Planters]`
  and `[Quests]` of `nm_config.ini` (`natro::report`) and names them as Fuzzy
  does. Natro keeps no loot or buff record, so its account shows neither;
* the account's CPU (over the minute) and memory, and its Roblox restarts.

Samples go to `/data/accounts/<name>/stats/<UTC date>.jsonl`, kept 60 days; the
last day is also in memory for the hive's cards. `summarize` turns a range into
chart steps and totals: honey gained is the sum of rises between readings (so
spending isn't a loss), with a reading ten times off its neighbours taken as a
misread; a total that drops means the macro started a new session. The
dashboard asks `/api/accounts/<name>/history?range=1h|24h|7d|30d` and
`/api/history` (the hive), and draws the charts itself (`static/stats.js`, SVG).
The main chart is one timeline: honey made, what the macro was doing (each
step's gathering and converting seconds, from the macro's totals), the honey
counter, the backpack and each buff's uptime, in lanes on one time axis
with one crosshair and one readout, so a dip lines up with its cause. The
idea comes from Natro's hourly report; here it is live, interactive and the
same for every macro.

### A new BeeHive version

The container cannot update itself (it has no Docker socket, on purpose), so
the dashboard only says when `latest` is newer and shows the command. CI bakes
the commit and repository an image is built from into it (`BEEHIVE_REVISION`,
`BEEHIVE_REPOSITORY`); a local build has no commit and never asks. Every six
hours the hub runs `beehive-fetch beehive-release <repo> <commit>`
(`fetch/src/release.rs`, on Cordial's HTTP client): the newest successful
`image.yml` run on main names the commit `latest` was built from, and GitHub's
compare says how many commits that is ahead of ours. Two unsigned API calls per
check; 0 (same, older, or another branch) shows nothing. `release.rs` keeps the
answer in the hive snapshot, and "Later" hides that version in the browser.

## Layout

| Path | What |
|---|---|
| `hub/src/` | the hub (Rust: tokio + axum, async on one thread); unit tests next to the code |
| `hub/web/` | the dashboard: Preact + htm, no build step |
| `hub/reader/` | the hub's text reader for the statistics (Python, on the image's RapidOCR) |
| `hub/config/cordial/` | FastFlag profiles |
| `fetch/` | the Rust helpers: `beehive-fetch` (on Cordial's own `cordial-update` crate), `beehive-seat`, `beehive-capture` |
| `patches/fuzzy/`, `patches/cordial/`, `patches/natro/`, `patches/wine/` | our changes to upstream, as `git format-patch` files |
| `docker/Dockerfile` | the one image |
| `docker/natro/` | Natro's bridge (`beehive-natro.c`) and the list of Wine modules we build |
| `docker/macro/` | the macro's Python packages |
| `scripts/` | the patch workflow, and `macro-layout.mjs` for the Macro tab |

### Which language where

* **Rust**: everything BeeHive itself runs: the hub and the helpers in `fetch/`.
  They are two crates because the helpers build on Cordial's crates and need its
  system libraries; the hub needs neither.
* **Python**: Fuzzy Macro, which is upstream code we patch and do not
  rewrite, and the hub's small text reader (`hub/reader/`), which reuses the
  RapidOCR that Fuzzy already brings rather than a second text reader in Rust. The hub talks to it over Unix sockets (JSON lines on `macro.sock`,
  HTTP on `hub.sock`), never by importing it, so each macro is its own process
  that can crash and restart alone.
* **C**: our patches to Wine, and `beehive-natro.exe`, which has to be a Windows
  program because it stands in for one.
* **AutoHotkey**: only Natro Macro, upstream code we patch as little as Fuzzy.
* **JavaScript**: the dashboard (Preact + htm in the browser), and
  `scripts/macro-layout.mjs`, which runs Fuzzy's own page scripts to read how it
  groups its settings.

## Commands

```bash
just test                 # fmt check, clippy, unit tests (run before every commit)
just build                # the image. Behind a TLS proxy: BEEHIVE_BUILD_CA=... BEEHIVE_BUILD_NETWORK=host
just up / down / logs
just patch-setup fuzzy    # .work/fuzzy = upstream@pin + our patches as commits (also cordial, natro, wine)
just patch-refresh fuzzy  # write those commits back to patches/fuzzy/
just patch-check fuzzy    # do the patches still apply to the pinned commit?
just cordial-bump <version> <sha256> <commit>
just macro-layout         # the Macro tab's layout, from .work/fuzzy (needs node)
```

## The Macro tab

For Fuzzy, the dashboard's Macro tab shows its settings in Fuzzy's own grouping:
categories, their pages, and the groups on each page.
`scripts/macro-layout.mjs` reads that grouping from Fuzzy's pages
(`src/webapp/htmlImports/tabs/*.html`) and writes it to
`hub/web/static/macro/layout.json`, which is committed. When the Fuzzy pin
moves, run `just patch-setup fuzzy` and `just macro-layout`, and commit the
layout with the bump.

The macro still decides what exists. A setting appears only when the macro's
defaults have it, and every change goes through the macro's own checks. The
item pictures (hotbar, planters, nectars) are Fuzzy's, copied into the image
at build time.

For Natro, the tab shows `hub/web/static/macro/natro.json`: every setting a
person sets in Natro (`settings/nm_config.ini`, and the manual planter cycles in
`settings/manual_planters.ini`), with the same controls. Left out on purpose:
Natro's window (theme, position), hotkeys and auto-clicker (BeeHive starts and
stops it), update channel (updates are off), and what Natro records itself
(`Last*`, `Total*`, `Session*`, quest progress, planter state). When the Natro
pin moves, check the keys and defaults (`nm_importConfig` and
`nm_importManualPlanters` in `submacros/natro_macro.ahk`) against it.

## Bumping Cordial

When Roblox updates past what Cordial supports, accounts roll back to the
build they ran before and the dashboard says an update is needed. Once Cordial
has a release that loads the new Roblox, `just cordial-bump` moves the image,
`fetch/Cargo.toml` and `patches/cordial` to it together. A new image clears the
automatic rollbacks, so accounts try the newest Roblox again.
