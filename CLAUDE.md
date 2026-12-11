# BeeHive — rules for working in this repo

BeeHive runs Bee Swarm Simulator macros for several Roblox accounts in **one
container**: one Rust **hub** process owns the dashboard, the accounts and
the Roblox build; each account is a headless sway desktop with Cordial and one
macro: a patched Fuzzy Macro, or Natro Macro in our minimal, display-less Wine. Read `docs/development.md` for the architecture.

## The one principle

**Advanced concepts, simple code.** Supervision trees, a single shared poller
fanned out over SSE, capability-scoped tokens, pinned and verified supply
chain: yes. Clever code: no. Prefer a plain function over a type, a type over
a trait, and a trait over a framework or a macro of our own. If a reader needs more than one pass to follow it, rewrite
it.

## Layout

| Path | What |
|---|---|
| `hub/src/` | the hub (Rust): web, accounts, Roblox builds, supervision; unit tests sit next to the code |
| `hub/web/` | UI: Preact + htm, no build step |
| `hub/reader/` | the hub's text reader for the statistics (honey), on the image's RapidOCR |
| `hub/config/cordial/` | FastFlag profiles |
| `fetch/` | the small Rust helpers: `beehive-fetch` (on Cordial's `cordial-update`), `beehive-seat`, `beehive-capture` |
| `patches/fuzzy/`, `patches/cordial/` | our changes to Fuzzy Macro and to Cordial's runtime, as `git format-patch` files |
| `patches/natro/`, `patches/wine/` | our changes to Natro Macro and to Wine (screen reads and input to our sockets), same format |
| `docker/natro/` | `beehive-natro.c` (the hub's end inside Wine, and the stand-in Roblox window) and the Wine modules we build |
| `docker/Dockerfile` | the one image |
| `docker/macro/` | the macro's Python packages (Fuzzy and `hub/reader/` are the only Python in the image) |
| `scripts/` | patch workflow; `macro-layout.mjs` (JS, because it runs Fuzzy's own page scripts) |

## Commands

```bash
just test          # fmt check, clippy, unit tests (run before every commit)
just build         # the image. Behind a TLS proxy: BEEHIVE_BUILD_CA=... BEEHIVE_BUILD_NETWORK=host
just up / down / logs
just patch-setup fuzzy   # .work/fuzzy = upstream@pin + our patches as commits
just patch-refresh fuzzy # write those commits back to patches/fuzzy/
just patch-check fuzzy   # patches still apply to the pinned commit?
```

## Rules

### Security (non-negotiable)
- The hub's port is the only one, bound to loopback by default. Everything else listens on loopback or a Unix socket.
- Every new route goes through the `security` middleware in `web.rs`. State changes need same-origin + `X-Beehive: 1`.
- Credentials stop at the hub: nothing from the browser is passed on to a process (the live screen relays VNC bytes only). Never add a proxy to an internal web page.
- Fuzzy only gets its account's per-start socket token. Internal communication is IPC (Unix sockets), not new ports.
- The user should not need to know the tools behind BeeHive: the UI talks about accounts, the game and the macro (name the macro), and errors say what to do.
- Anything the game or the macro reports is rendered as text. Never `innerHTML`, never `dangerouslySetInnerHTML`.
- No inline `<script>`/`style=""` in our pages: CSP is `script-src 'self'`. Set styles through Preact's `style` object.
- The container stays non-root, read-only, `cap_drop: ALL`, `no-new-privileges`. If something needs a write, give it a tmpfs or `/data`.
- Join links go through `normalize_join_link` (allowlist). Never pass a URL from outside to a process unchecked.
- Never commit `.env`, a Roblox cookie, or a session file.

### Supply chain
- Pin everything: the Rust toolchain (`hub/rust-toolchain.toml`, same as `RUST_IMAGE`), base images by digest, git sources by commit (`ADD repo.git#<sha>`), Cordial's release `.deb` by SHA-256 + Sigstore signature (cosign, identity = Cordial's release workflows), npm tarballs by sha512, pip by exact version.
- When Roblox updates and Cordial fails with `LOAD FAILED ... cannot locate symbol`, check Cordial's releases for a fix and `just cordial-bump`.
- Download code at build time and verify it. Never fetch code at runtime (Fuzzy's self-updater is disabled for this reason). The Roblox build is the one runtime download, through `beehive-fetch`, which checks Roblox's signature.
- Bumping a pin is its own commit that says what changed upstream.

### Patches (Fuzzy, Cordial)
- Same workflow for both: `just patch-setup <project>`, edit and commit in `.work/<project>`, `just patch-refresh <project>`.
- Cordial: only `cordial-run` is rebuilt from patched source; everything else is the verified release `.deb`. Keep `CORDIAL_SRC_COMMIT` and `fetch/Cargo.toml`'s rev equal to the release tag's commit (`just cordial-bump` does both).
- Never edit Fuzzy in the image build or the hub. Change `.work/fuzzy`, commit there, `just patch-refresh fuzzy`.
- Keep the four patches thematic (platform, matcher, OCR, headless/API). Fix a patch with a `fixup!` commit + autosquash, not a fifth patch.
- On Linux, game logic follows the Windows client: use `WINDOWS_UI` from `modules/platformLinux.py`, not `sys.platform`.
- One macro per account, switched only while the macro is off. Each macro keeps its own folder under the account; never let one macro's reset touch the other's.
- Natro talks to the hub only through beehive-natro.exe's stdin/stdout (`natro.rs`, `ipc::natro_lines`); its join links go through `normalize_join_link` like Fuzzy's. Its settings file is written only while Natro is not running.
- Wine: build only the modules in `docker/natro/wine-modules.txt`. A module Natro turns out to need is added there, with a comment saying what breaks without it.
- There is no X server. On Linux the macro sends input through Cordial's control socket (`modules/controls/linuxInput.py`, imported as `pag`) and reads frames with grim (`platformLinux.grab`). Never add pyautogui, pynput, mss or Xlib back.

### Hub
- Tokio (one thread) and axum, async throughout. A blocking call (image encoding, password hashing, file copies, big file reads) goes through `util::blocking`.
- Never hold a `Mutex` guard across an `.await`, and never lock an account's state twice in one expression. Take what you need into locals first.
- Child processes go through `procs::Managed` (restart with back-off, bounded logs, process groups, `kill_on_drop`). Give it a `LineWatch` that returns a `Halt` when restarting can't help.
- The live snapshot is built by **one** loop in `hub.rs`, only while someone listens (a `watch` channel; each tab gets the newest). Don't add per-request polling.
- Config is environment variables, read once in `config.rs`, documented in `.env.example`. Child processes get their environment from `Config`, never from `std::env` directly.
- No `unsafe`, no `unwrap()` on anything from outside (files, sockets, requests); errors the user sees say what to do.

### UI
- Preact + htm from `/static/vendor/preact-htm.js` (vendored at build). No bundler, no other framework.
- Small components, hooks for data (`useHive`, `useInterval`). Live hive data comes from the SSE stream; per-tab data may poll, and pauses when the tab is hidden.
- Reuse the CSS tokens in `app.css` (`--honey`, `--panel`, ...). It must work in dark and light themes and at phone width.

### Tests and commits
- `just test` passes before every commit. New behaviour in the hub gets a unit test next to it (`#[cfg(test)]`). Tests drive real processes and sockets through stand-ins (`testing.rs`): a shell script on the test PATH, a Unix socket that answers.
- Commit messages: imperative subject, a body that says why.
