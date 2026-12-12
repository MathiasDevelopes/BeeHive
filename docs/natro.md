# Natro Macro in BeeHive: why it works this way, and what was measured

Natro Macro is the second macro an account can play with (the first is Fuzzy
Macro). How the pieces fit is in `development.md` ("Natro Macro"); this page
keeps the reasons and the numbers.

## Idea

Natro Macro (AutoHotkey v2, GPL-3.0) expects Windows: a window called "Roblox"
from `RobloxPlayerBeta.exe`, a screen to read with GDI, and SendInput. Our game is
a Linux process on a Wayland desktop. So we fake the Windows side and share
everything else:

```
Natro (AutoHotkey32.exe; patched only to skip its update check and report to the hub)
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
| `WScript.Shell`'s `Exec`: the child gets its pipes, and `StdOut.ReadAll` works. Natro runs every walk (gathering, paths), its pattern check and its helper windows as a child AutoHotkey fed through `Exec` | `patches/wine/0003` (wshom), `0004` (scrrun) | 1 + ~30 lines, upstreamable |
| Patterns and paths uploaded in the dashboard, for every account: copied into the account's Natro at each start; Natro's trust list is dropped so it asks nobody | `hub/src/natro/library.rs`, `/data/natro/{patterns,paths}` | |
| No release check at start (BeeHive never runs downloaded code) | `patches/natro/0001` | 3 lines |
| The fake game window and the hub's end | `docker/natro/beehive-natro.c` (one PE, two names) | ~250 lines |
| Status line and run state to the hub | `patches/natro/0002` (`nm_BeeHive`) | ~20 lines |
| GUI offset found by shape, not by picture: upstream's fix for "Unable to detect in-game GUI offset" (Dec 2026), taken alone from NatroMacroDev's `OCR-text-search` branch. Drop it when the pin reaches a release with it | `patches/natro/0003` (`GetYOffset`) | ~100 lines |
| Back from Pine Tree on foot, not by cannon: upstream rolled the 1.1.2 path back (NatroMacroDev main, #123), after which it came back with a full bag, missed the hive and reset instead of converting | `patches/natro/0004` (`paths/wf-pinetree.ahk`) | ~75 lines |
| Upstream's new reset (NatroMacroDev main, #111 and #124): it confirms the hive by the Make Honey prompt or the honeycomb's colour, where 1.1.2's checks reset nine times and restarted Roblox | `patches/natro/0005` (`nm_Reset`) | ~350 lines |
| Upstream's small fixes since 1.1.2 (NatroMacroDev main): a cheaper move speed check in every walk step (#100), an Unlock fix (#103), no field boost dice under the E prompt (#119), vicious bee fields (#115), new inventory and planter pictures (#111) | `patches/natro/0007` | ~60 lines |
| Natro says when it does not find its hive (after the walk back, after a reset); the hub keeps a full-size picture of that moment and shows it in the account's events | `patches/natro/0006`, `lost` in `beehive-natro.c`, `hub/src/account/screens.rs` | ~10 + ~100 lines |
| The hub's side: process, prefix, settings file, bridge lines | `hub/src/natro.rs`, `account::ipc::natro_lines` | |
| The Wine modules we build | `docker/natro/wine-modules.txt` | ~150 of ~860 |

Prefix setup (once per account, by the hub on the first Start): `wineboot -i`, then
`HKCU\Software\Wine\Drivers Graphics=null` and
`HKLM\Software\Classes\roblox\shell\open\command = "C:\beehive\RobloxPlayerBeta.exe" "%1"`
(Natro reads `HKCR\roblox`, which Wine serves from HKLM). Natro then reports
"Web Version" and starts.

## Measured (4 vCPU cloud container, stand-ins for the game unless said)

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
  | on top of the image | ~840 MB | ~320 MB |
* Natro's pictures against the live game: its GUI-offset check (the first thing
  Start needs) finds the pollen bar in a screenshot from a live account on an
  NVIDIA desktop (offset 22; 21 with the shape check of `patches/natro/0003`, ported
  to Python for the test, which also follows the bar when the picture moves down).
* Screen reads on a GPU desktop: each capture waits for the next refresh, so 100
  single pixels took 1.7 s on the live account. Serving reads from the last
  picture for 30 ms (and taking a 128 px tile for a read of a few pixels):
  3 ms against a capture service paced like a GPU (17 ms per picture).

## Natro or BeeHive?

When Natro misses its hive, the Events tab says so ("Natro missed its hive") with a
link to the picture of that moment (`/data/accounts/<name>/screens`, the newest 12,
PNG at full size):

* At its hive with the Make Honey prompt on screen: Natro did not read the screen
  right. Suspect the screen read (`patches/wine/0001`, beehive-capture) or the GUI
  offset, and run Natro's picture check on the PNG: it is the same pixels Natro got.
* Somewhere else: the walk went wrong. A wrong path or move speed setting is Natro's
  (try another field, or check upstream's issues); keys that arrive late or not at
  all are BeeHive's (input goes through Cordial's control socket).
* Natro's own log (`settings/debug_log.txt`, the Logs tab's "Macro log") shows what
  it did before: `Traveling: Hive` then `Resetting` is a missed hive after a walk.

## Not known until a live game

1. Natro's movement timing with input going through Cordial (one short socket
   connection per event, as Fuzzy does).
2. CPU while gathering.
3. Whether Natro's other checks (hive claim, field and planter pictures) match
   Cordial's client as its GUI offset does.

## Left for later

* Upstream Natro is moving its text reading to Windows' OCR engine
  (`Windows.Media.Ocr`, NatroMacroDev's `OCR-text-search` branch) and starts it
  at launch. Wine has no such engine, so a pin past that change needs one: a
  small Wine module that hands the picture to the hub's reader (`hub/reader/`)
  is the likely way.

* Per-account prefixes could link `system32`/`syswow64` to a read-only template
  in the image instead of 128 MB copies (to verify that Wine accepts it).
